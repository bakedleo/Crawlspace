//! The app itself: what it knows, what clicks do, and its two windows. Everything here runs on
//! the UI thread; network work runs in tokio tasks that report back with `push`.

use crate::app::{sys, theme, tray, view};
use crate::{Look, Machines, MainWindow, PanelWindow, SshRow};
use crawlspace::core::appearance::{ThemeMode, DEFAULT_SCHEME};
use crawlspace::core::icon::ICONS;
use crawlspace::core::machines::{self, overview, Action, Host, Link, Progress, Reading};
use crawlspace::core::settings::{clean_address, proxmox_command, split_token, Connection, Settings};
use crawlspace::core::ssh::{self, KeyState};
use crawlspace::net::proxmox::{Client, Error};
use crawlspace::net::tls::PinState;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Everything that can happen.
pub enum Cmd {
    TrayClick,
    /// Another start of the program asks for the main window.
    Show,
    Tick,
    ThemeChanged,
    /// From the task of a connection: its id, the run of that task, and what it read.
    Read(String, u64, Result<Reading, Error>),
    Acted(String, u32, Action, Result<(), Error>),
    KeyChecked(String, KeyState),
    KeyMade(Result<(), String>),
    Click(Click),
}

pub enum Click {
    Act(String, u32, i32),
    Ssh(String, u32),
    Console(String, u32),
    ClosePanel,
    OpenMain(i32),
    Quit,
    PageShown(i32),
    Edit(String),
    Remove(String),
    Trust(String),
    CopyCommand,
    Save,
    MakeKey,
    CopyKey,
    UserEdited,
    PutKey(String, u32),
    CheckKeys,
    Autostart(bool),
    Appearance,
    Icon(i32),
    Link(String),
    Logs,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Hands something over to the app; from any thread.
pub fn push(c: Cmd) {
    if let Err(e) = slint::invoke_from_event_loop(move || handle(c)) {
        log::error!("event loop: {e}");
    }
}

fn handle(c: Cmd) {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut a) => {
            if let Some(a) = a.as_mut() {
                a.on(c)
            }
        }
        // (a window that opens can run the event loop inside a command: try again shortly)
        Err(_) => slint::Timer::single_shot(Duration::from_millis(15), move || push(c)),
    });
}

pub fn start(demo: bool, show_main: bool, rt: tokio::runtime::Handle) {
    let app = App::new(demo, rt);
    let first = app.hosts.is_empty();
    APP.with(|a| *a.borrow_mut() = Some(app));
    push(Cmd::Tick);
    if show_main || first || demo {
        push(Cmd::Click(Click::OpenMain(if first { 2 } else { 0 })));
    }
}

/// Closes the windows before the event loop is gone.
pub fn stop() {
    APP.with(|a| a.borrow_mut().take());
    tray::remove();
}

/// A task that keeps reading one server.
struct Run {
    number: u64,
    client: Arc<Client>,
    pins: Arc<Mutex<PinState>>,
    wake: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct App {
    demo: bool,
    rt: tokio::runtime::Handle,
    file: PathBuf,
    settings: Settings,
    hosts: Vec<Host>,
    runs: HashMap<String, Run>,
    next_run: u64,
    new_certificate: Vec<String>,
    /// By "user@address".
    keys: HashMap<String, KeyState>,
    checking: Vec<String>,
    key_error: String,
    main: Option<MainWindow>,
    panel: Option<PanelWindow>,
    panel_shown: Option<Instant>,
    panel_hidden: Option<Instant>,
    editing: String,
    copied: Option<Instant>,
    styled: Cell<bool>,
}

impl App {
    fn new(demo: bool, rt: tokio::runtime::Handle) -> App {
        let file = sys::config_dir().join("settings.json");
        let mut settings = if demo { Settings::default() } else { Settings::load(&file) };
        if demo {
            settings.ssh_user = "alex".into();
        }
        theme::set_appearance(&settings.appearance);
        let mut app = App {
            demo,
            rt,
            file,
            settings,
            hosts: if demo { machines::demo() } else { vec![] },
            runs: HashMap::new(),
            next_run: 0,
            new_certificate: vec![],
            keys: HashMap::new(),
            checking: vec![],
            key_error: String::new(),
            main: None,
            panel: None,
            panel_shown: None,
            panel_hidden: None,
            editing: String::new(),
            copied: None,
            styled: Cell::new(true),
        };
        if !demo {
            for c in app.settings.connections.clone() {
                app.hosts.push(Host::new(&c.id, &c.name, &c.address));
                app.connect(&c);
            }
        }
        app
    }

    fn save(&self) {
        if !self.demo {
            if let Err(e) = self.settings.save(&self.file) {
                log::error!("settings not saved: {e}");
            }
        }
    }

    // ------------------------------------------------------------ servers

    fn host(&mut self, id: &str) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|h| h.id == id)
    }

    /// Starts reading a server, in place of an older task for it.
    fn connect(&mut self, c: &Connection) {
        self.new_certificate.retain(|x| x != &c.id);
        let secret = match sys::unprotect(&c.token_secret_enc) {
            Ok(s) if !s.is_empty() => s,
            other => {
                if let Err(e) = other {
                    log::error!("token: {e}");
                }
                self.runs.remove(&c.id);
                if let Some(h) = self.host(&c.id) {
                    h.link = Link::Failed("The saved token can't be read. Run the command again and paste the new token.".into());
                }
                return;
            }
        };
        let mut pins = PinState::default();
        if !c.fingerprint.is_empty() {
            let name = c.address.split(':').next().unwrap_or_default().to_string();
            pins.pinned.insert(name, c.fingerprint.clone());
        }
        let pins = Arc::new(Mutex::new(pins));
        let client = Arc::new(Client::new(&c.address, &c.token_id, &secret, pins.clone()));
        let wake = Arc::new(tokio::sync::Notify::new());
        self.next_run += 1;
        let number = self.next_run;
        let task = self.rt.spawn({
            let (id, client, wake) = (c.id.clone(), client.clone(), wake.clone());
            async move {
                let mut failures = 0;
                loop {
                    let r = client.read().await;
                    failures = if r.is_ok() { 0 } else { failures + 1 };
                    push(Cmd::Read(id.clone(), number, r));
                    // soon at first, then less often
                    let wait = if failures == 0 { 4 } else { (5 * failures).min(30) };
                    let _ = tokio::time::timeout(Duration::from_secs(wait), wake.notified()).await;
                }
            }
        });
        self.runs.insert(c.id.clone(), Run { number, client, pins, wake, task });
    }

    fn on_read(&mut self, id: String, number: u64, r: Result<Reading, Error>) {
        let Some(run) = self.runs.get(&id).filter(|r| r.number == number) else { return };
        match r {
            Ok(reading) => {
                // the certificate of a server that took the token is the right one from now on
                let seen = run.pins.lock().unwrap().pinned.values().next().cloned();
                if let (Some(fp), Some(c)) = (seen, self.settings.connections.iter_mut().find(|c| c.id == id)) {
                    if c.fingerprint != fp {
                        c.fingerprint = fp;
                        self.save();
                    }
                }
                if let Some(h) = self.host(&id) {
                    if h.link != Link::Connected {
                        log::info!("{id}: connected, Proxmox {}, {} machines", reading.version, reading.machines.len());
                    }
                    h.link = Link::Connected;
                    h.reading = reading;
                }
            }
            Err(e) => {
                if e == Error::CertificateChanged && !self.new_certificate.contains(&id) {
                    self.new_certificate.push(id.clone());
                }
                let link = Link::Failed(e.for_people().into());
                if let Some(h) = self.host(&id) {
                    if h.link != link {
                        log::warn!("{id}: {e}");
                    }
                    h.link = link;
                }
            }
        }
        self.show_state();
    }

    fn act(&mut self, id: String, vmid: u32, action: i32) {
        let Some(action) = Action::from_index(action) else { return };
        let demo = self.demo;
        let Some(h) = self.host(&id) else { return };
        let Some(m) = h.machine(vmid).cloned() else { return };
        // (a second click, or a machine that changed in the meantime)
        if h.is_busy(vmid) || h.link != Link::Connected || !action.fits(m.running) {
            return;
        }
        h.set_note(vmid, Some(Progress::Busy(action)));
        if demo {
            slint::Timer::single_shot(Duration::from_secs(3), move || push(Cmd::Acted(id, vmid, action, Ok(()))));
        } else if let Some(run) = self.runs.get(&id) {
            let client = run.client.clone();
            self.rt.spawn(async move {
                let mut r = client.act(&m.node, vmid, action).await;
                // what the list shows next must be the new state
                if r.is_ok() {
                    if let Err(e) = client.read().await {
                        r = if e == Error::NoAnswer { Ok(()) } else { Err(e) };
                    }
                }
                push(Cmd::Acted(id, vmid, action, r));
            });
        }
        self.show_state();
    }

    fn on_acted(&mut self, id: String, vmid: u32, action: Action, r: Result<(), Error>) {
        let demo = self.demo;
        if let Some(run) = self.runs.get(&id) {
            run.wake.notify_one();
        }
        if let Some(h) = self.host(&id) {
            match r {
                Ok(()) if demo => machines::demo_done(h, vmid, action),
                Ok(()) => {
                    h.set_note(vmid, None);
                    // shown at once; the next reading confirms it
                    if let Some(m) = h.reading.machines.iter_mut().find(|m| m.vmid == vmid) {
                        m.running = matches!(action, Action::Start | Action::Restart);
                    }
                }
                Err(e) => {
                    log::warn!("{id}: machine {vmid} {action:?}: {e}");
                    h.set_note(vmid, Some(Progress::Failed(action)));
                }
            }
        }
        self.show_state();
    }

    // ------------------------------------------------------------ windows

    /// Puts the machines and their states into the open windows and the tray icon.
    fn show_state(&self) {
        let (dot, text) = overview(&self.hosts);
        tray::set_status(dot, &text);
        if let Some(w) = &self.panel {
            view::machines(&w.global::<Machines>(), &self.hosts);
        }
        if let Some(w) = &self.main {
            view::machines(&w.global::<Machines>(), &self.hosts);
            w.set_connections(view::connections(&self.hosts, |id| self.new_certificate.iter().any(|x| x == id)));
        }
        self.show_keys();
    }

    fn restyle(&self) {
        let (p, icon) = (theme::palette(), theme::icon());
        if let Some(w) = &self.main {
            view::look(&w.global::<Look>(), &p, icon);
            w.invoke_set_scheme(p.dark);
        }
        if let Some(w) = &self.panel {
            view::look(&w.global::<Look>(), &p, icon);
            w.invoke_set_scheme(p.dark);
        }
        tray::icon_changed();
        self.style_frames();
    }

    /// Title bars, icons and accents. Slint makes a window a moment after `show`, and takes the
    /// accent of Windows then: tried again until it is there.
    fn style_frames(&self) {
        let p = theme::palette();
        let mut done = true;
        if let Some(w) = self.main.as_ref().map(|w| w.window()).filter(|w| w.is_visible()) {
            view::set_widget_accent(w, p.accent);
            match hwnd_of(w) {
                Some(h) => {
                    tray::set_window_icon(h);
                    sys::set_title_bar(h, p.dark, p.bg, p.text);
                }
                None => done = false,
            }
        }
        if let Some(w) = self.panel.as_ref().map(|w| w.window()).filter(|w| w.is_visible()) {
            view::set_widget_accent(w, p.accent);
            match hwnd_of(w) {
                Some(h) => panel_frame(h, p.dark),
                None => done = false,
            }
        }
        self.styled.set(done);
        if !done {
            slint::Timer::single_shot(Duration::from_millis(40), || push(Cmd::Tick));
        }
    }

    fn open_main(&mut self, page: i32) {
        self.hide_panel();
        if self.main.is_none() {
            let w = match MainWindow::new() {
                Ok(w) => w,
                Err(e) => return log::error!("main window: {e}"),
            };
            w.global::<Look>().set_icon_font(sys::icon_face().into());
            w.set_demo(self.demo);
            w.set_version(crawlspace::VERSION.into());
            view::appearance_lists(&w);
            wire_main(&w);
            wire_machines(&w.global::<Machines>());
            self.main = Some(w);
            self.edit("");
        }
        let w = self.main.as_ref().unwrap();
        w.set_page(page);
        w.set_autostart(!self.demo && sys::autostart_enabled());
        w.set_ssh_user(self.settings.ssh_user.as_str().into());
        view::appearance(w, &self.settings.appearance);
        self.show_state();
        self.restyle();
        let w = self.main.as_ref().unwrap();
        if let Err(e) = w.show() {
            log::error!("main window: {e}");
        }
        self.restyle();
        bring_to_front(self.main.as_ref().unwrap().window());
        if page == 1 {
            self.check_keys();
        }
    }

    fn tray_click(&mut self) {
        // the click that closed the panel (it lost the focus) must not open it again
        if self.panel_hidden.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) {
            return;
        }
        if self.panel_shown.is_some() {
            return self.hide_panel();
        }
        if self.panel.is_none() {
            let w = match PanelWindow::new() {
                Ok(w) => w,
                Err(e) => return log::error!("panel: {e}"),
            };
            w.global::<Look>().set_icon_font(sys::icon_face().into());
            wire_machines(&w.global::<Machines>());
            w.on_dismissed(|| click(Click::ClosePanel));
            w.on_settings(|| click(Click::OpenMain(0)));
            w.on_set_up(|| click(Click::OpenMain(2)));
            w.on_quit(|| click(Click::Quit));
            self.panel = Some(w);
        }
        self.show_state();
        self.restyle();
        let w = self.panel.as_ref().unwrap();
        w.invoke_fold();
        let (area, scale) = sys::work_area(tray::icon_at());
        let px = |v: f32| (v * scale).round() as i32;
        let at = slint::PhysicalPosition::new(area.right - px(384.0 + 12.0), area.bottom - px(560.0 + 12.0));
        w.window().set_position(at);
        if let Err(e) = w.show() {
            log::error!("panel: {e}");
        }
        w.window().set_position(at);
        self.panel_shown = Some(Instant::now());
        self.style_frames();
        bring_to_front(self.panel.as_ref().unwrap().window());
        watch_panel();
    }

    fn hide_panel(&mut self) {
        if self.panel_shown.take().is_some() {
            self.panel_hidden = Some(Instant::now());
            if let Some(w) = &self.panel {
                let _ = w.hide();
            }
        }
    }

    /// Closes the panel once another window has the focus.
    fn check_panel(&mut self) {
        let Some(since) = self.panel_shown else { return };
        let Some(h) = self.panel.as_ref().and_then(|w| hwnd_of(w.window())) else { return };
        let front = unsafe { GetForegroundWindow() };
        if front != h && since.elapsed() > Duration::from_millis(500) {
            self.hide_panel();
        }
    }

    // ------------------------------------------------------------ connections page

    fn edit(&mut self, id: &str) {
        let c = self.settings.connections.iter().find(|c| c.id == id).cloned().unwrap_or_default();
        self.editing = c.id.clone();
        if let Some(w) = &self.main {
            w.set_editing(c.id.into());
            w.set_c_name(c.name.into());
            w.set_c_address(c.address.into());
            w.set_c_token(SharedString::new());
            w.set_c_message(SharedString::new());
        }
    }

    fn save_connection(&mut self) -> Result<(), String> {
        let Some(w) = &self.main else { return Ok(()) };
        let address = clean_address(&w.get_c_address())?;
        let name = match w.get_c_name().trim() {
            "" => address.clone(),
            n => n.to_string(),
        };
        let mut c = self.settings.connections.iter().find(|c| c.id == self.editing).cloned().unwrap_or_default();
        let token = w.get_c_token();
        if !token.trim().is_empty() || c.token_secret_enc.is_empty() {
            let (id, secret) = split_token(&token)?;
            c.token_id = id;
            c.token_secret_enc = sys::protect(&secret).map_err(|e| {
                log::error!("token not encrypted: {e}");
                "Windows could not encrypt the token, so it was not saved.".to_string()
            })?;
        }
        if self.demo {
            return Err("This is the demo. Start Crawlspace without --demo to add your servers.".into());
        }
        if c.address != address {
            c.fingerprint.clear();
        }
        c.name = name;
        c.address = address;
        if c.id.is_empty() {
            c.id = self.settings.free_id();
            self.settings.connections.push(c.clone());
            self.hosts.push(Host::new(&c.id, &c.name, &c.address));
        } else {
            for old in self.settings.connections.iter_mut().filter(|x| x.id == c.id) {
                *old = c.clone();
            }
            if let Some(h) = self.host(&c.id) {
                *h = Host::new(&c.id, &c.name, &c.address);
            }
        }
        self.save();
        self.connect(&c);
        self.edit("");
        Ok(())
    }

    fn remove(&mut self, id: &str) {
        self.runs.remove(id);
        self.hosts.retain(|h| h.id != id);
        self.settings.connections.retain(|c| c.id != id);
        self.save();
        if self.editing == id {
            self.edit("");
        }
    }

    // ------------------------------------------------------------ SSH

    fn target(&self, id: &str, vmid: u32) -> Option<String> {
        let m = self.hosts.iter().find(|h| h.id == id)?.machine(vmid)?;
        ssh::target(&self.settings.ssh_user, m.guest.address.as_deref()?)
    }

    fn open_ssh(&mut self, id: &str, vmid: u32) {
        let Some(t) = self.target(id, vmid) else {
            // no user name yet: that is asked for on the page of the keys
            return self.open_main(1);
        };
        self.hide_panel();
        if self.demo {
            return;
        }
        if let Err(e) = sys::powershell(&ssh::open_script(&t)) {
            log::error!("PowerShell: {e}");
        }
    }

    fn put_key(&mut self, id: &str, vmid: u32) {
        let (Some(t), Some(key)) = (self.target(id, vmid), sys::public_key()) else { return };
        if self.demo {
            self.keys.insert(t, KeyState::Works);
            return self.show_keys();
        }
        if let Err(e) = sys::powershell(&ssh::put_key_script(&t, &key.to_string_lossy())) {
            log::error!("PowerShell: {e}");
        }
    }

    /// Finds out on which servers the key works.
    fn check_keys(&mut self) {
        if sys::public_key().is_none() && !self.demo {
            return self.show_keys();
        }
        for h in &self.hosts {
            for m in h.reading.machines.iter().filter(|m| m.can_ssh()) {
                let Some(t) = self.target(&h.id, m.vmid) else { continue };
                if self.checking.contains(&t) {
                    continue;
                }
                if self.demo {
                    self.keys.entry(t).or_insert(if m.vmid == 102 { KeyState::NotThere } else { KeyState::Works });
                    continue;
                }
                self.checking.push(t.clone());
                self.rt.spawn_blocking(move || {
                    let state = match sys::ssh_quiet(&ssh::check_args(&t)) {
                        Ok((ok, messages)) => ssh::key_state(ok, &messages),
                        Err(e) => {
                            log::error!("ssh: {e}");
                            KeyState::NoAnswer
                        }
                    };
                    push(Cmd::KeyChecked(t, state));
                });
            }
        }
        self.show_keys();
    }

    fn show_keys(&self) {
        let Some(w) = self.main.as_ref().filter(|w| w.get_page() == 1) else { return };
        let key = sys::public_key();
        w.set_has_key(key.is_some() || self.demo);
        if self.demo {
            w.set_key_details("Ed25519, made 30 December 2026".into());
        } else if let Some(k) = &key {
            let kind = if k.ends_with("id_ed25519.pub") { "Ed25519" } else if k.ends_with("id_rsa.pub") { "RSA" } else { "ECDSA" };
            let made = std::fs::metadata(k).and_then(|m| m.modified()).ok().map(|t| chrono::DateTime::<chrono::Local>::from(t).format(", made %-d %B %Y").to_string());
            w.set_key_details(format!("{kind}{}", made.unwrap_or_default()).into());
        }
        w.set_ssh_message(self.key_error.as_str().into());
        w.set_ssh_user_bad(!self.settings.ssh_user.is_empty() && !ssh::valid_user(&self.settings.ssh_user));
        let mut rows = vec![];
        for h in &self.hosts {
            for m in h.reading.machines.iter().filter(|m| m.can_ssh()) {
                let t = self.target(&h.id, m.vmid);
                let state = t.as_ref().and_then(|t| self.keys.get(t));
                let checking = t.as_ref().is_some_and(|t| self.checking.contains(t));
                let (dot, text) = match state {
                    _ if checking => (1, "Checking…"),
                    Some(KeyState::Works) => (0, "Key works"),
                    Some(KeyState::NotThere) => (3, "No key yet"),
                    Some(KeyState::HostChanged) => (2, "Server changed"),
                    Some(KeyState::NoAnswer) => (2, "No answer"),
                    None => (3, "Not checked"),
                };
                let mut details = t.unwrap_or_else(|| m.guest.address.clone().unwrap_or_default());
                if state == Some(&KeyState::HostChanged) {
                    details += ". Another server answers here now. If you installed it again, Open SSH shows how to forget the old one";
                }
                rows.push(SshRow {
                    host: h.id.as_str().into(),
                    vmid: m.vmid as i32,
                    name: m.name.as_str().into(),
                    details: details.into(),
                    state: dot,
                    state_text: text.into(),
                    can_put: state == Some(&KeyState::NotThere) && !checking,
                });
            }
        }
        use slint::Model;
        if !w.get_ssh_rows().iter().eq(rows.iter().cloned()) {
            w.set_ssh_rows(ModelRc::new(VecModel::from(rows)));
        }
    }

    // ------------------------------------------------------------ what happens

    fn copied(&mut self) {
        self.copied = Some(Instant::now());
        slint::Timer::single_shot(Duration::from_millis(2100), || push(Cmd::Tick));
    }

    fn on(&mut self, c: Cmd) {
        match c {
            Cmd::TrayClick => self.tray_click(),
            Cmd::Show => self.open_main(0),
            Cmd::Tick => {
                if !self.styled.get() {
                    self.style_frames();
                }
                self.check_panel();
                if self.copied.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                    self.copied = None;
                    if let Some(w) = &self.main {
                        w.set_c_copied(false);
                        w.set_key_copied(false);
                    }
                }
                if self.runs.is_empty() {
                    self.show_state();
                }
            }
            Cmd::ThemeChanged => {
                if theme::refresh() {
                    self.restyle();
                } else {
                    self.style_frames();
                }
            }
            Cmd::Read(id, number, r) => self.on_read(id, number, r),
            Cmd::Acted(id, vmid, a, r) => self.on_acted(id, vmid, a, r),
            Cmd::KeyChecked(t, state) => {
                self.checking.retain(|x| x != &t);
                self.keys.insert(t, state);
                self.show_keys();
            }
            Cmd::KeyMade(r) => {
                self.key_error = match r {
                    Ok(()) => String::new(),
                    Err(e) => {
                        log::error!("key: {e}");
                        "The key could not be made. The log says why.".into()
                    }
                };
                self.check_keys();
            }
            Cmd::Click(c) => self.on_click(c),
        }
    }

    fn on_click(&mut self, c: Click) {
        match c {
            Click::Act(id, vmid, a) => self.act(id, vmid, a),
            Click::Ssh(id, vmid) => self.open_ssh(&id, vmid),
            Click::Console(id, vmid) => {
                if let Some(h) = self.hosts.iter().find(|h| h.id == id) {
                    if let Some(m) = h.machine(vmid).filter(|_| !self.demo) {
                        let port = if h.address.contains(':') { "" } else { ":8006" };
                        sys::open_url(&format!("https://{}{port}/?console=kvm&novnc=1&vmid={vmid}&node={}&resize=scale", h.address, m.node));
                    }
                }
                self.hide_panel();
            }
            Click::ClosePanel => self.hide_panel(),
            Click::OpenMain(page) => self.open_main(page),
            Click::Quit => {
                let _ = slint::quit_event_loop();
            }
            Click::PageShown(page) => {
                if page == 1 {
                    self.check_keys();
                }
            }
            Click::Edit(id) => self.edit(&id),
            Click::Remove(id) => {
                self.remove(&id);
                self.show_state();
            }
            Click::Trust(id) => {
                if let Some(c) = self.settings.connections.iter_mut().find(|c| c.id == id) {
                    c.fingerprint.clear();
                    let c = c.clone();
                    self.connect(&c);
                    if let Some(h) = self.host(&id) {
                        h.link = Link::Connecting;
                    }
                }
                self.show_state();
            }
            Click::CopyCommand => {
                let suffix = format!("{:04x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() & 0xffff));
                match sys::copy_text(&proxmox_command(&suffix)) {
                    Ok(()) => {
                        if let Some(w) = &self.main {
                            w.set_c_copied(true);
                        }
                        self.copied();
                    }
                    Err(e) => log::error!("clipboard: {e}"),
                }
            }
            Click::Save => {
                let r = self.save_connection();
                if let (Err(why), Some(w)) = (r, &self.main) {
                    w.set_c_message(why.into());
                }
                self.show_state();
            }
            Click::MakeKey => {
                self.rt.spawn_blocking(|| push(Cmd::KeyMade(sys::make_key().map_err(|e| e.to_string()))));
            }
            Click::CopyKey => {
                let text = sys::public_key().and_then(|p| std::fs::read_to_string(p).ok());
                match text.map(|t| sys::copy_text(t.trim())) {
                    Some(Ok(())) => {
                        if let Some(w) = &self.main {
                            w.set_key_copied(true);
                        }
                        self.copied();
                    }
                    Some(Err(e)) => log::error!("clipboard: {e}"),
                    None => {}
                }
            }
            Click::UserEdited => {
                if let Some(w) = &self.main {
                    self.settings.ssh_user = w.get_ssh_user().trim().to_string();
                }
                self.save();
                self.show_keys();
            }
            Click::PutKey(id, vmid) => self.put_key(&id, vmid),
            Click::CheckKeys => self.check_keys(),
            Click::Autostart(on) => {
                if !self.demo {
                    if let Err(e) = sys::set_autostart(on) {
                        log::error!("start with Windows: {e}");
                    }
                    if let Some(w) = &self.main {
                        w.set_autostart(sys::autostart_enabled());
                    }
                }
            }
            Click::Appearance => {
                if let Some(w) = &self.main {
                    let a = &mut self.settings.appearance;
                    a.theme = [ThemeMode::Windows, ThemeMode::Light, ThemeMode::Dark][w.get_theme_index().clamp(0, 2) as usize];
                    a.match_icon = w.get_match_icon();
                    a.scheme = usize::try_from(w.get_scheme_index() - 1).ok().and_then(|i| ICONS.get(i)).map_or(DEFAULT_SCHEME, |i| i.id).into();
                }
                self.appearance_changed();
            }
            Click::Icon(i) => {
                if let Some(icon) = usize::try_from(i).ok().and_then(|i| ICONS.get(i)) {
                    self.settings.appearance.icon = icon.id.into();
                    self.appearance_changed();
                }
            }
            Click::Link(to) => sys::open_url(&to),
            Click::Logs => sys::open_url(&sys::data_dir().to_string_lossy()),
        }
    }

    fn appearance_changed(&mut self) {
        self.save();
        theme::set_appearance(&self.settings.appearance);
        if let Some(w) = &self.main {
            view::appearance(w, &self.settings.appearance);
        }
        self.restyle();
    }
}

fn click(c: Click) {
    push(Cmd::Click(c));
}

fn wire_machines(m: &Machines) {
    m.on_act(|id, vmid, a| click(Click::Act(id.into(), vmid as u32, a)));
    m.on_ssh(|id, vmid| click(Click::Ssh(id.into(), vmid as u32)));
    m.on_console(|id, vmid| click(Click::Console(id.into(), vmid as u32)));
}

fn wire_main(w: &MainWindow) {
    w.on_page_shown(|p| click(Click::PageShown(p)));
    w.on_edit_connection(|id| click(Click::Edit(id.into())));
    w.on_remove_connection(|id| click(Click::Remove(id.into())));
    w.on_trust_certificate(|id| click(Click::Trust(id.into())));
    w.on_copy_command(|| click(Click::CopyCommand));
    w.on_save_connection(|| click(Click::Save));
    w.on_make_key(|| click(Click::MakeKey));
    w.on_copy_key(|| click(Click::CopyKey));
    w.on_ssh_user_edited(|| click(Click::UserEdited));
    w.on_put_key(|id, vmid| click(Click::PutKey(id.into(), vmid as u32)));
    w.on_check_keys(|| click(Click::CheckKeys));
    w.on_set_autostart(|on| click(Click::Autostart(on)));
    w.on_save_appearance(|| click(Click::Appearance));
    w.on_pick_icon(|i| click(Click::Icon(i)));
    w.on_open_link(|to| click(Click::Link(to.into())));
    w.on_open_logs(|| click(Click::Logs));
}

/// Looks a few times a second whether the panel still has the focus, while it is open.
fn watch_panel() {
    slint::Timer::single_shot(Duration::from_millis(120), || {
        let open = APP.with(|a| {
            let Ok(mut a) = a.try_borrow_mut() else { return true };
            let Some(a) = a.as_mut() else { return false };
            a.check_panel();
            a.panel_shown.is_some()
        });
        if open {
            watch_panel();
        }
    });
}

/// The native window, once there is one.
fn hwnd_of(w: &slint::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = w.window_handle();
    let h = handle.window_handle().ok()?;
    match h.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// The panel has rounded corners and no button on the taskbar.
fn panel_frame(h: HWND, dark: bool) {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let want = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
        if ex != want {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want);
        }
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let dark = dark as i32;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
    }
}

fn bring_to_front(w: &slint::Window) {
    w.set_minimized(false);
    if let Some(h) = hwnd_of(w) {
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }
}
