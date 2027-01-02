//! A private key of the user's own, on the page of the keys. Neither it nor its passphrase is
//! ever written to the log.

use super::*;
use crawlspace::core::keys::{self, Key};

/// The text of a private key. Its Debug says nothing.
#[derive(Clone)]
pub struct Secret(String);

pub enum Click {
    File,
    Paste,
    Unlock(Secret),
    Cancel,
    /// Back to the key that the PC had before.
    Own,
}

pub enum Done {
    /// The file or the clipboard was read. None: the user picked nothing.
    Read(Option<Result<Secret, String>>),
    /// The name of the file that holds it now.
    Kept(Result<String, String>),
}

pub fn wire(w: &MainWindow) {
    let send = |c| click(super::Click::Import(c));
    w.on_import_file(move || send(Click::File));
    w.on_import_paste(move || send(Click::Paste));
    w.on_unlock_key(move |p| send(Click::Unlock(Secret(p.into()))));
    w.on_cancel_import(move || send(Click::Cancel));
    w.on_use_own_key(move || send(Click::Own));
}

impl App {
    pub fn on_import_click(&mut self, c: Click) {
        match c {
            Click::Own if self.demo => {}
            // (the dialog has a thread of its own, so that this one goes on)
            Click::File => drop(self.rt.spawn_blocking(|| {
                let read = sys::pick_file("Choose a Private SSH Key").map(|f| {
                    let small = std::fs::metadata(&f).is_ok_and(|m| m.len() < 100_000);
                    let text = if small { std::fs::read(&f).ok() } else { None };
                    text.and_then(|t| String::from_utf8(t).ok()).map(Secret).ok_or("This file is not a private SSH key.".to_string())
                });
                push(Cmd::Import(Done::Read(read)));
            })),
            Click::Paste => self.on_import(Done::Read(Some(sys::clipboard().map(Secret).ok_or("Copy the private key first, for example in your password manager.".into())))),
            Click::Unlock(p) => {
                if let Some(k) = self.locked_key.clone() {
                    self.import(k, &p.0);
                }
            }
            Click::Cancel => {
                self.locked_key = None;
                self.say_import("", false);
            }
            Click::Own => {
                self.settings.key.clear();
                self.save();
                sys::use_key("");
                self.new_key_counts();
                self.say_import("The PC’s own key is used again. The imported one stays in the .ssh folder.", false);
            }
        }
    }

    pub fn on_import(&mut self, d: Done) {
        match d {
            Done::Read(None) => {}
            Done::Read(Some(Err(why))) => self.say_import(&why, true),
            Done::Read(Some(Ok(k))) => self.import(k, ""),
            Done::Kept(Err(why)) => {
                log::error!("importing a key: {why}");
                self.say_import("Windows could not keep the key. The logs under Settings > Crawlspace say why.", true);
            }
            Done::Kept(Ok(name)) => {
                self.settings.key = name.clone();
                self.save();
                if !sys::use_key(&name) {
                    return self.say_import("Windows could not keep the key. The logs under Settings > Crawlspace say why.", true);
                }
                self.new_key_counts();
                self.say_import("The key is imported, and new machines get it. Servers that only have the previous key can still be reached with that one. Press Put Key on Server to add this one there.", false);
            }
        }
    }

    fn import(&mut self, k: Secret, passphrase: &str) {
        let (private, public) = match keys::read(&k.0, passphrase) {
            Ok(Key::Whole { private, public }) => (private, Some(public)),
            Ok(Key::Older(text)) => (text, None),
            Ok(Key::Locked) => {
                self.locked_key = Some(k);
                return self.say_import("", false);
            }
            Err(why) => return self.say_import(why, true),
        };
        self.locked_key = None;
        let now = sys::public_key().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        if public.as_ref().is_some_and(|p| keys::same(p, &now)) {
            return self.say_import("This is the key that is used already.", false);
        }
        self.say_import("", false);
        if self.demo {
            return self.say_import("This is the demo, so the key is not kept.", false);
        }
        self.rt.spawn_blocking(move || push(Cmd::Import(Done::Kept(sys::keep_key(&private, public.as_deref()).map_err(|e| e.to_string())))));
    }

    /// What was known about the old key on the servers does not count any more.
    fn new_key_counts(&mut self) {
        self.keys.clear();
        self.key_error.clear();
        self.check_keys(true);
    }

    fn say_import(&self, text: &str, bad: bool) {
        if let Some(w) = &self.main {
            w.set_import_message(text.into());
            w.set_import_bad(bad);
            w.set_key_locked(self.locked_key.is_some());
        }
    }
}
