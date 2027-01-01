//! The app's own updates: when to look, when to install, and their page.

use super::*;
use crate::app::updater::{self, UpdateMsg};
use crate::Updates;
use crawlspace::core::problem::Problem;
use crawlspace::core::settings::{UpdateChannel, UpdateMode};
use crawlspace::VERSION;

#[derive(Default)]
pub struct State {
    status: String,
    available: Option<String>,
    ready: Option<String>,
    install_when_ready: bool,
    /// Check Now was used: nothing installs by itself until the window is closed.
    asked: bool,
    /// Release notes of the available version (Markdown, shown as plain text).
    notes: String,
    started: Option<Instant>,
    next_check: Option<Instant>,
    checking: bool,
    /// The version before, which waits for word that this one runs.
    after_update: Option<u32>,
}

/// Begins to look for updates.
pub fn start_updates(after_update: Option<u32>, install: Option<String>) {
    APP.with(|a| {
        let mut a = a.borrow_mut();
        let Some(a) = a.as_mut().filter(|a| !a.demo) else { return };
        a.update.started = Some(Instant::now());
        a.update.next_check = Some(Instant::now() + Duration::from_secs(20));
        a.update.after_update = after_update;
        updater::tidy(a.settings.updates.bad_versions.clone(), None);
        crate::app::shortcuts::sync(theme::icon());
        tick_later();
        if let Some(v) = install {
            slint::Timer::single_shot(Duration::from_secs(2), move || push(Cmd::Install(v)));
        }
    });
}

fn tick_later() {
    slint::Timer::single_shot(Duration::from_secs(1), || push(Cmd::UpdateTick));
}

/// The installer asks the app to quit. False when that would break something off.
pub fn leave() -> bool {
    let free = APP.with(|a| a.try_borrow().is_ok_and(|a| a.as_ref().is_some_and(|a| !a.is_working())));
    if free {
        click(Click::Quit);
    }
    free
}

pub fn wire(w: &MainWindow) {
    let g = w.global::<Updates>();
    g.on_save(|| click(Click::SaveUpdates));
    g.on_check(|| click(Click::CheckUpdates));
    g.on_install(|| click(Click::InstallUpdate));
}

impl State {
    /// For the settings: what is known of a new version, and whether there is one.
    pub fn line(&self) -> (String, bool) {
        let text = match (self.checking, self.available.is_some()) {
            (true, false) => "Checking…",
            _ if self.status.is_empty() => "Not checked yet",
            _ => &self.status,
        };
        (text.into(), self.available.is_some())
    }
}

impl App {
    /// Something is being done on a server.
    fn is_working(&self) -> bool {
        self.making.as_ref().is_some_and(|m| !m.finished())
            || self.hosts.iter().any(|h| h.notes.iter().any(|n| matches!(n.what, Progress::Busy(_))))
            || self.care.values().any(|c| c.is_busy())
            || !self.updating.is_empty()
            || self.nas.is_busy()
            || self.people.is_busy()
            || self.tidy.is_busy()
    }

    /// Nobody is using the app.
    fn is_idle(&self) -> bool {
        let open = |w: Option<&slint::Window>| w.is_some_and(|w| w.is_visible());
        !self.is_working() && self.panel_shown.is_none() && !open(self.main.as_ref().map(|w| w.window()))
    }

    pub fn show_updates(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Updates>();
        let u = &self.update;
        g.set_mode(self.settings.updates.mode as i32);
        g.set_betas(self.settings.updates.channel == UpdateChannel::PreRelease);
        g.set_busy(u.checking);
        g.set_status(match u.checking {
            true if u.install_when_ready => "Downloading the update. Crawlspace restarts when it is done.".into(),
            true => "Checking…".into(),
            false if u.status.is_empty() => "Not checked yet.".into(),
            false => u.status.as_str().into(),
        });
        g.set_ready(u.available.is_some());
        g.set_notes(if u.available.is_some() { crawlspace::core::update::plain_notes(&u.notes).into() } else { SharedString::new() });
    }

    pub fn save_updates(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Updates>();
        self.settings.updates.mode = [UpdateMode::Automatic, UpdateMode::Notify, UpdateMode::Off][g.get_mode().clamp(0, 2) as usize];
        self.settings.updates.channel = if g.get_betas() { UpdateChannel::PreRelease } else { UpdateChannel::Stable };
        self.save();
    }

    /// Only looks: installing is for Update Now, or for later when updates are automatic.
    pub fn check_updates(&mut self) {
        self.update.asked = true;
        self.start_update_check(false);
    }

    fn start_update_check(&mut self, download: bool) {
        if self.demo {
            self.update.status = up_to_date();
            return self.show_updates();
        }
        if self.update.checking {
            return;
        }
        self.update.checking = true;
        let pre = self.settings.updates.channel == UpdateChannel::PreRelease;
        updater::check(&self.rt, pre, self.settings.updates.bad_versions.clone(), download);
        self.show_updates();
    }

    pub fn on_update(&mut self, m: UpdateMsg) {
        self.update.checking = false;
        match m {
            UpdateMsg::UpToDate => {
                self.update.status = up_to_date();
                self.update.available = None;
                self.update.ready = None;
                self.update.install_when_ready = false;
            }
            UpdateMsg::Available { version, notes } => {
                self.update.status = format!("Version {version} is available. You have {VERSION}.");
                self.update.notes = notes;
                if self.update.ready.as_ref().is_some_and(|r| *r != version) {
                    self.update.ready = None; // an older one was downloaded earlier
                }
                if !self.update.asked && self.update.available.as_deref() != Some(&version) {
                    tray::notify("Crawlspace Update", &format!("Version {version} is available. Open Settings > Crawlspace to install it."));
                }
                self.update.available = Some(version);
                if self.update.install_when_ready {
                    // Update Now was clicked while this check ran
                    self.start_update_check(true);
                }
            }
            UpdateMsg::Ready { version, notes } => {
                self.update.notes = notes;
                self.update.status = format!("Version {version} is downloaded and checked. You have {VERSION}.");
                self.update.available = Some(version.clone());
                self.update.ready = Some(version);
            }
            UpdateMsg::Failed(e) => {
                self.update.status = e.text("Crawlspace");
                self.update.install_when_ready = false;
            }
        }
        self.show_updates();
    }

    pub fn update_now(&mut self) {
        if let Some(v) = self.update.ready.clone().filter(|_| !self.is_working()) {
            return self.install_update(&v);
        }
        self.update.install_when_ready = true;
        if self.update.ready.is_none() {
            self.start_update_check(true);
        } else {
            self.update.status = "Crawlspace installs the update as soon as it is done with your servers.".into();
        }
        self.show_updates();
    }

    pub fn install_update(&mut self, version: &str) {
        log::info!("installing update {version}");
        self.save();
        // the window that is open comes back
        let open = self.main.as_ref().is_some_and(|w| w.window().is_visible());
        let extra = if open { vec![] } else { vec!["--autostart".to_string()] };
        // the new one has its own
        tray::remove();
        match updater::install(version, &extra) {
            Ok(true) => {
                log::info!("new version started; exiting");
                if let Some(number) = self.secret.take() {
                    sys::take_back(number);
                }
                sys::end_process();
            }
            Ok(false) => {
                self.settings.updates.bad_versions.push(version.to_string());
                self.save();
                self.update.available = None;
                self.update.status = format!("Version {version} did not start, so Crawlspace kept {VERSION}.");
                tray::create();
                tray::notify("Update Rolled Back", &self.update.status);
            }
            Err(e) => {
                log::error!("update {version}: {e:#}");
                self.update.status = Problem::of(&e).text("Crawlspace");
                tray::create();
                tray::notify("Update Failed", &self.update.status);
            }
        }
        // (one that failed is looked for again at the next check)
        self.update.ready = None;
        self.update.install_when_ready = false;
        self.show_state();
        self.show_updates();
    }

    /// Once a second.
    pub fn update_tick(&mut self) {
        tick_later();
        let Some(started) = self.update.started else { return };
        if started.elapsed() > Duration::from_secs(3) {
            if let Some(pid) = self.update.after_update.take() {
                updater::signal_started(pid);
                tray::notify("Crawlspace Updated", &format!("Now running version {VERSION}."));
            }
        }
        let mode = self.settings.updates.mode;
        if mode != UpdateMode::Off && self.update.next_check.is_some_and(|t| Instant::now() >= t) {
            self.update.next_check = Some(Instant::now() + Duration::from_secs(6 * 3600));
            self.start_update_check(mode == UpdateMode::Automatic);
        }
        if self.update.asked && !self.main.as_ref().is_some_and(|w| w.window().is_visible()) {
            self.update.asked = false;
        }
        if let Some(v) = self.update.ready.clone() {
            let by_itself = mode == UpdateMode::Automatic && !self.update.asked && self.is_idle() && started.elapsed() > Duration::from_secs(30);
            // (a few seconds after the start: an update that just ran must finish first)
            if by_itself || (self.update.install_when_ready && !self.is_working() && started.elapsed() > Duration::from_secs(5)) {
                self.install_update(&v);
            }
        }
    }
}

fn up_to_date() -> String {
    format!("Up to date (checked {}).", chrono::Local::now().format("%H:%M"))
}
