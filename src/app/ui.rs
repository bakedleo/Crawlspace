//! The app itself: what it knows, what clicks do, and its two windows. Everything here runs on
//! the UI thread; network work runs in tokio tasks that report back with `push`.

use crate::app::{sys, theme, tray, view};
use crate::{Look, Machines, MainWindow, Nav, New, PanelWindow};
use crawlspace::core::arrange::{self, Order, Orders, Ways};
use crawlspace::core::appearance::{ThemeMode, DEFAULT_SCHEME};
use crawlspace::core::create::{self, Place};
use crawlspace::core::icon::ICONS;
use crawlspace::core::machines::{self, overview, Action, Host, Link, Progress, Reading};
use crawlspace::core::pattern::Pattern;
use crawlspace::core::settings::{clean_address, proxmox_command, split_token, Connection, Settings};
use crawlspace::core::ssh::{self, KeyState};
use crawlspace::net::create::{make, set_affinity, Making, Ssh};
use crawlspace::net::names::{self, Dns, Located, Names};
use crawlspace::net::unifi::{Reservation, Unifi};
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

mod backups;
mod care;
mod moves;
mod entry;
mod import;
mod copies;
mod nas;
mod people;
mod sheets;
mod tidy;
mod updates;
mod watch;
pub use updates::{leave, start_updates};

/// Everything that can happen.
pub enum Cmd {
    TrayClick,
    /// Another start of the program asks for the main window.
    Show,
    Tick,
    Watch(watch::News),
    ThemeChanged,
    /// From the task of a connection: its id, the run of that task, and what it read.
    Read(String, u64, Result<Reading, Error>),
    Acted(String, u32, Action, Result<(), Error>),
    KeyChecked(String, KeyState),
    /// Whether a Proxmox server lets the app set processor affinity.
    Affinity(String, ssh::Root),
    /// About a server, by user@host.
    Care(String, care::News),
    /// Whether UniFi lets the app in.
    Unifi(String, Result<(), String>),
    /// For a new machine on this host: the suggested address, and whether UniFi was asked too.
    Suggested(String, Option<std::net::Ipv4Addr>, Option<Result<(), String>>),
    /// The next free number of the server with this id, and whether a typed one is free there.
    Number(String, u32),
    NumberChecked(String, String, bool),
    Entry(entry::Done),
    Nas(nas::Done),
    People(people::Done),
    Update(crate::app::updater::UpdateMsg),
    UpdateTick,
    Install(String),
    /// The addresses of hosts, by Place::key.
    Own(Vec<(String, std::net::Ipv4Addr)>),
    /// What an address that was typed for a new machine belongs to.
    IpChecked(String, Option<names::Taken>),
    /// The private key has been in the clipboard long enough.
    TakeBack(u32),
    /// Whether DNS knows an address that was typed.
    Known(String, bool),
    Import(import::Done),
    /// Whether Remote Desktop answers at this name.
    Desktop(String, bool),
    KeyMade(Result<(), String>),
    /// What the servers offer for a new machine, or why there is nothing.
    Places(Result<Vec<Place>, String>),
    Making(Box<Making>),
    /// Affinity was tried again for the machine that was made.
    AffinitySet(Result<(), String>),
    Tidy(tidy::Done),
    Sheet(sheets::Done),
    Backups(backups::Done),
    Click(Click),
}

pub enum Click {
    Act(String, u32, i32),
    Entry(entry::Click),
    Nas(nas::Click),
    People(people::Click),
    Sheet(sheets::Click),
    SaveUpdates,
    CheckUpdates,
    InstallUpdate,
    Licenses,
    HostSsh(String),
    Quick(String, u32, String),
    WentBack,
    Ssh(String, u32),
    Desktop(String, u32),
    Console(String, u32),
    Address(String, u32, String),
    Server(care::ServerClick),
    SaveUnifi,
    EditUnifi,
    RemoveUnifi,
    Patterns,
    FirstIp(String, String),
    NameEdited,
    NumberEdited,
    IpEdited,
    ClosePanel,
    OpenMain(i32),
    Quit,
    PageShown(i32),
    /// In the list: 0 Show, 1 Sort By, 2 Group By, and which one.
    Way(&'static Ways, i32, i32),
    Edit(String),
    Remove(String),
    Trust(String),
    /// With a new token, or without.
    CopyCommand(bool),
    Tidy(tidy::Click),
    CheckAffinity,
    SetAffinity,
    /// True: a cluster.
    Add(bool),
    AddHost,
    DropHost(usize),
    Save,
    MakeKey,
    Import(import::Click),
    CopyKey,
    CopyPrivateKey,
    UserEdited,
    PutKey(String, u32),
    Pick(care::Pick),
    Autostart(bool),
    /// What to warn about was changed.
    Warn,
    Appearance,
    Icon(i32),
    Link(String),
    Logs,
    SetupEdited,
    /// On this host: the connection and the name.
    NewMachine(String, String),
    /// The page of a machine: "whole/number".
    ShowMachine(String),
    PickedPlace,
    PickedOther,
    Core(i32),
    CopyLine(i32),
    Create,
    CloseNew,
    Again,
    AppAgain,
    OpenMadeApp,
    StartOver,
    OpenMade,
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
    if app.settings.unread {
        tray::notify("Settings Not Read", "Windows did not let Crawlspace read its settings, so it shows none and saves none. Close Crawlspace, wait a moment, and start it again.");
    }
    let first = app.hosts.is_empty();
    APP.with(|a| *a.borrow_mut() = Some(app));
    push(Cmd::Tick);
    if show_main || first || demo {
        push(Cmd::Click(Click::OpenMain(if first { 2 } else { 10 })));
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
    wake: Arc<tokio::sync::Notify>,
    /// Set to forget what DNS and UniFi said before.
    fresh: Arc<std::sync::atomic::AtomicBool>,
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
    unifi: Option<(Arc<Mutex<PinState>>, Arc<Unifi>)>,
    unifi_state: Option<Result<(), String>>,
    /// The same connection, for the tasks that read the servers.
    unifi_now: Arc<Mutex<Option<Arc<Unifi>>>>,
    /// How machines are named, for the readers of the Proxmox servers.
    pattern: Arc<Mutex<Pattern>>,
    /// The addresses of the hosts, by Place::key, and the hosts that were on when they were read.
    own: HashMap<String, std::net::Ipv4Addr>,
    own_asked: HashMap<String, Vec<String>>,
    /// The machine that the user is asked about, and its entry for UniFi.
    fix: Option<(String, u32, Option<entry::Before>)>,
    tidy: tidy::Tidy,
    nas: nas::All,
    people: people::State,
    update: updates::State,
    /// By connection: whether the server lets the app set processor affinity.
    affinity: HashMap<String, bool>,
    /// The same for all that it lets the app do as root.
    root: HashMap<String, ssh::Root>,
    sheets: sheets::State,
    backups: backups::State,
    /// The connections whose token the server refuses.
    bad_token: Vec<String>,
    /// What is known of the Ubuntu servers, by user@host.
    care: HashMap<String, care::Care>,
    moves: moves::Moves,
    watch: watch::State,
    /// The ones that wait for their updates, by connection and number.
    updating: Vec<(String, u32)>,
    /// The machines that are picked in the list, as "whole" and number, while some can be.
    /// How each list is arranged.
    orders: RefCell<Orders>,
    picked: Option<std::collections::BTreeSet<(String, u32)>>,
    /// The apps that are picked on their page: user@host, whether it is a container, and its id.
    picked_apps: Option<std::collections::BTreeSet<care::Which>>,
    /// What is still to be done with them. Each server does one after another.
    app_queue: Vec<(care::Which, crawlspace::core::apps::Power)>,
    /// Those of the last click that did not work.
    app_failed: Vec<String>,
    /// The private key is in the clipboard under this number.
    secret: Option<u32>,
    /// A key that waits for its passphrase.
    locked_key: Option<import::Secret>,
    typed_known: HashMap<String, (bool, Instant)>,
    key_error: String,
    main: Option<MainWindow>,
    panel: Option<PanelWindow>,
    places: Vec<Place>,
    /// The host that a new machine was asked for on: its connection and name.
    wanted: (String, String),
    making: Option<Making>,
    /// The connection of the server that `making` is about.
    making_on: String,
    panel_shown: Option<Instant>,
    /// Where Back leads from the page of a machine, if that is not the list.
    came: Option<sheets::Came>,
    panel_hidden: Option<Instant>,
    /// Since when the panel has a window of Windows, and which one was in front of it last.
    panel_ready: Option<Instant>,
    panel_front: isize,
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
            settings.setup.time_zone = "Europe/Amsterdam".into();
            for h in machines::demo() {
                settings.connections.push(Connection { id: h.id, name: h.name, address: h.address, token_id: "crawlspace@pve!app-1a2b".into(), token_secret_enc: "made up".into(), ..Default::default() });
            }
        }
        if demo {
            settings.unfinished.push(crawlspace::core::settings::Unfinished { connection: "attic".into(), name: "test-old".into(), mac: "BC:24:11:00:00:09".into(), ip: "192.168.1.29".into(), dns: "test-old.home.arpa".into() });
        }
        theme::set_appearance(&settings.appearance);
        let pattern = Arc::new(Mutex::new(settings.names.clone()));
        let lists = settings.lists.clone();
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
            unifi: None,
            unifi_state: None,
            unifi_now: Arc::default(),
            pattern,
            own: if demo { [("attic/pve".into(), [192, 168, 1, 10].into()), ("basement/pve".into(), [192, 168, 1, 99].into())].into() } else { HashMap::new() },
            own_asked: HashMap::new(),
            fix: None,
            tidy: Default::default(),
            nas: Default::default(),
            people: Default::default(),
            update: Default::default(),
            affinity: HashMap::new(),
            root: HashMap::new(),
            sheets: Default::default(),
            backups: Default::default(),
            bad_token: vec![],
            care: HashMap::new(),
            moves: Default::default(),
            watch: Default::default(),
            updating: vec![],
            orders: RefCell::new(Orders::load(&lists)),
            picked: None,
            picked_apps: None,
            app_queue: vec![],
            app_failed: vec![],
            secret: None,
            locked_key: None,
            typed_known: HashMap::new(),
            key_error: String::new(),
            main: None,
            panel: None,
            places: vec![],
            wanted: Default::default(),
            making: None,
            making_on: String::new(),
            panel_shown: None,
            came: None,
            panel_hidden: None,
            panel_ready: None,
            panel_front: 0,
            editing: String::new(),
            copied: None,
            styled: Cell::new(true),
        };
        app.sheets.history = if demo { crawlspace::core::history::demo(chrono::Utc::now().timestamp()) } else { crawlspace::core::history::History::load(&sys::config_dir().join("history.json")) };
        if !demo {
            if !sys::use_key(&app.settings.key) {
                log::warn!("the imported key is gone, so the PC's own is used");
            }
            for c in app.settings.connections.clone() {
                app.hosts.push(Host::new(&c.id, &c.name, &c.address));
                app.connect(&c);
            }
            app.connect_unifi();
        }
        app.connect_nas();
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
        self.own_asked.remove(&c.id);
        let secret = match sys::unprotect(&c.token_secret_enc) {
            Ok(s) if !s.is_empty() => s,
            other => {
                if let Err(e) = other {
                    log::error!("token: {e}");
                }
                self.runs.remove(&c.id);
                if let Some(h) = self.host(&c.id) {
                    h.link = Link::Failed("The saved token can't be read. Replace it with a new one.".into());
                }
                return;
            }
        };
        let client = Arc::new(Client::new(c, &secret, Arc::default()));
        let wake = Arc::new(tokio::sync::Notify::new());
        self.next_run += 1;
        let number = self.next_run;
        let fresh = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = self.rt.spawn({
            let (id, client, wake, pattern) = (c.id.clone(), client.clone(), wake.clone(), self.pattern.clone());
            let (unifi, fresh) = (self.unifi_now.clone(), fresh.clone());
            async move {
                let mut failures = 0;
                let mut names = Arc::new(Names::default());
                let mut located = Located::default();
                loop {
                    if fresh.swap(false, std::sync::atomic::Ordering::Relaxed) {
                        names = Arc::new(Names::default());
                        located = Located::default();
                    }
                    let mut r = client.read().await;
                    if let Ok(reading) = &mut r {
                        let unifi = unifi.lock().unwrap().clone();
                        if let Some(u) = unifi {
                            located.ask(reading, &client, &u).await;
                        }
                        located.put(reading);
                        let (names, mut with, pattern) = (names.clone(), std::mem::take(reading), pattern.lock().unwrap().clone());
                        let with = tokio::task::spawn_blocking(move || {
                            names.fill(&sys::WindowsDns, &pattern, &mut with);
                            with
                        });
                        match with.await {
                            Ok(with) => *reading = with,
                            Err(_) => return,
                        }
                    }
                    failures = if r.is_ok() { 0 } else { failures + 1 };
                    push(Cmd::Read(id.clone(), number, r));
                    // soon at first, then less often
                    let wait = if failures == 0 { 4 } else { (5 * failures).min(30) };
                    let waiting = async {
                        tokio::select! {
                            _ = wake.notified() => {}
                            _ = async { client.look_around().await; std::future::pending::<()>().await } => {}
                        }
                    };
                    let _ = tokio::time::timeout(Duration::from_secs(wait), waiting).await;
                }
            }
        });
        self.runs.insert(c.id.clone(), Run { number, client, wake, fresh, task });
    }

    fn on_read(&mut self, id: String, number: u64, r: Result<Reading, Error>) {
        let Some(run) = self.runs.get(&id).filter(|r| r.number == number) else { return };
        match r {
            Ok(reading) => {
                // the certificate of a server that took the token is the right one from now on
                let hosts = run.client.hosts();
                if let Some(c) = self.settings.connections.iter_mut().find(|c| c.id == id) {
                    if c.hosts != hosts || c.fingerprint != hosts[0].fingerprint || c.peers != reading.peers || c.cluster != reading.cluster {
                        c.set_order(hosts);
                        c.peers = reading.peers.clone();
                        c.cluster = reading.cluster.clone();
                        self.save();
                    }
                }
                self.bad_token.retain(|x| x != &id);
                if !self.affinity.contains_key(&id) {
                    self.check_affinity(&id);
                }
                self.read_own(&id, &reading);
                if let Some(h) = self.host(&id) {
                    if h.link != Link::Connected {
                        log::info!("{id}: connected, Proxmox {}, {} machines", reading.version, reading.machines.len());
                    }
                    h.link = Link::Connected;
                    h.reading = reading;
                    self.put_typed();
                }
                if self.main.as_ref().is_some_and(|w| matches!(w.get_page(), 0 | 10 | 11) && w.window().is_visible()) {
                    // one that has just started
                    self.check_keys(false);
                    self.check_servers(false);
                }
            }
            Err(e) => {
                if e == Error::CertificateChanged && !self.new_certificate.contains(&id) {
                    self.new_certificate.push(id.clone());
                }
                if e == Error::TokenRefused && !self.bad_token.contains(&id) {
                    self.bad_token.push(id.clone());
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

    /// Puts the typed addresses into the machines, and asks DNS about the ones it was not asked yet.
    fn put_typed(&mut self) {
        for h in &mut self.hosts {
            for vmid in h.reading.machines.iter().map(|m| m.vmid).collect::<Vec<_>>() {
                let typed = self.settings.addresses.get(&h.key(vmid)).cloned();
                let known = typed.as_ref().is_some_and(|t| self.typed_known.get(t).is_some_and(|(k, _)| *k));
                if let Some(m) = h.reading.machines.iter_mut().find(|m| m.vmid == vmid) {
                    m.typed = typed.map(|t| (t, known));
                }
            }
        }
        if self.demo {
            return;
        }
        for t in self.settings.addresses.values().cloned().collect::<Vec<_>>() {
            let old = self.typed_known.get(&t).map_or(true, |(k, at)| at.elapsed() > Duration::from_secs(if *k { 600 } else { 30 }));
            if old && ssh::valid_host(&t) && t.parse::<std::net::IpAddr>().is_err() {
                // (asked once at a time; what was known before counts until the answer)
                let known = self.typed_known.get(&t).is_some_and(|(k, _)| *k);
                self.typed_known.insert(t.clone(), (known, Instant::now()));
                self.rt.spawn_blocking(move || {
                    let known = !sys::WindowsDns.addresses(&t).is_empty();
                    push(Cmd::Known(t, known));
                });
            }
        }
    }

    fn act(&mut self, id: String, vmid: u32, action: i32) {
        let Some(action) = Action::from_index(action) else { return };
        let demo = self.demo;
        let Some(h) = self.host(&id) else { return };
        let Some(m) = h.machine(vmid).cloned() else { return };
        // (a second click, or a machine that changed in the meantime)
        if !h.usable(&m) || !action.fits(m.running) {
            return;
        }
        if self.is_worked_on(&id, vmid) {
            return self.notice(&format!("{} is being changed now. Try again when that has ended.", m.name), true);
        }
        let Some(h) = self.host(&id) else { return };
        h.set_note(vmid, Some(Progress::Busy(action)));
        if demo {
            slint::Timer::single_shot(Duration::from_secs(3), move || push(Cmd::Acted(id, vmid, action, Ok(()))));
        } else if let Some(run) = self.runs.get(&id) {
            let client = run.client.clone();
            self.rt.spawn(async move {
                let mut r = if m.container { client.act_container(&m.node, vmid, action).await } else { client.act(&m.node, vmid, action).await };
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
        if let Some(w) = &self.panel {
            view::machines(&w.global::<Machines>(), &self.hosts, |_, _| Default::default(), vec![], &mut Order::new(&arrange::MACHINES));
            w.global::<Machines>().set_unifi(self.unifi.is_some());
        }
        if let Some(w) = &self.main {
            w.global::<Machines>().set_unifi(self.unifi.is_some());
            let more = |id: &str| {
                let c = self.settings.connections.iter().find(|c| c.id == id);
                (c.map(|c| c.token_id.clone()).unwrap_or_default(), self.bad_token.iter().any(|x| x == id), self.root.get(id).is_some_and(|r| *r != ssh::Root::All))
            };
            let all = view::connections(&w.get_connections(), &self.hosts, |id| self.new_certificate.iter().any(|x| x == id), more);
            if let Some(all) = all {
                w.set_connections(all);
            }
            use slint::Model;
            if let Some(r) = w.get_connections().iter().find(|r| r.id == self.editing.as_str()) {
                w.set_c_row(r);
            }
            if let (true, Some(c)) = (w.get_c_cluster() && w.get_c_form() == 2, self.settings.connections.iter().find(|c| c.id == self.editing)) {
                let h = self.hosts.iter().find(|h| h.id == c.id);
                view::renew_hosts(w, view::host_lines(&c.all_hosts(), h));
                w.set_c_nameless(h.map(view::nameless).unwrap_or_default().into());
            }
            view::unifi(w, self.settings.unifi.as_ref().map(|u| u.address.as_str()), self.unifi_state.as_ref());
            view::first_ips(w, &self.hosts, &self.first_ips(), |k| self.settings.first_ips.contains_key(k));
        }
        self.close_gone();
        self.show_keys();
        self.show_servers();
        self.show_unfinished();
        self.show_sheets();
    }

    /// The three choices above each list.
    fn show_ways(&self) {
        let Some(w) = &self.main else { return };
        let o = self.orders.borrow();
        // (the words stay the same lists, so that none is filled anew)
        let now = |was: crate::ListWays, o: &Order| match slint::Model::row_count(&was.filters) {
            0 => view::ways(o),
            _ => crate::ListWays { filter: o.filter as i32, sort: o.sort as i32, group: o.group as i32, ..was },
        };
        let (m, a, s, p) = (w.global::<Machines>(), w.global::<crate::Apps>(), w.global::<crate::Shares>(), w.global::<crate::People>());
        m.set_ways(now(m.get_ways(), &o.machines));
        a.set_ways(now(a.get_ways(), &o.apps));
        s.set_ways(now(s.get_ways(), &o.shares));
        p.set_ways(now(p.get_ways(), &o.people));
        let b = w.global::<crate::Sheets>();
        b.set_ways(now(b.get_ways(), &o.backups));
    }

    /// Every list, as far as its page is open.
    fn show_lists(&self) {
        self.show_servers();
        self.show_nas();
        self.show_people();
    }

    /// The user comes to a list, so nothing moves under them when its rows find their places anew.
    fn arrange_again(&self) {
        self.orders.borrow_mut().each().into_iter().for_each(Order::again);
    }

    /// Leaves the page of a machine that is gone, for the list.
    fn close_gone(&self) {
        let Some(w) = &self.main else { return };
        let opened = w.get_opened();
        let own = opened.strip_prefix("own/").and_then(|i| i.parse::<usize>().ok()).is_some_and(|i| i < self.settings.servers.len());
        if !opened.is_empty() && !own && !machines::shown(&self.hosts).any(|h| h.reading.machines.iter().any(|m| opened == format!("{}/{}", h.whole(), m.vmid).as_str())) {
            w.set_opened(SharedString::new());
        }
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
            wire_new(&w);
            watch::wire(&w.global::<crate::Watch>());
            wire_ways(&w);
            listen(&w);
            self.main = Some(w);
            self.show_ways();
            self.edit("");
        }
        let w = self.main.as_ref().unwrap();
        let hidden = !w.window().is_visible();
        // (what is typed there stays, when it is the page that is wanted)
        if w.get_page() != page {
            w.invoke_visit(page);
        }
        w.set_autostart(!self.demo && sys::autostart_enabled());
        w.set_ssh_user(self.settings.ssh_user.as_str().into());
        w.set_time_zone(self.settings.setup.time_zone.as_str().into());
        w.set_packages(self.settings.setup.packages.as_str().into());
        w.set_security_updates(self.settings.setup.security_updates);
        w.set_proxmox_pattern(self.settings.names.proxmox.as_str().into());
        w.set_dns_pattern(self.settings.names.dns.as_str().into());
        w.set_pattern_hint(view::pattern_hint(&self.settings.names).into());
        view::appearance(w, &self.settings.appearance);
        if hidden {
            self.arrange_again();
        }
        self.show_warn_settings();
        self.show_updates();
        self.show_state();
        self.restyle();
        let w = self.main.as_ref().unwrap();
        if let Err(e) = w.show() {
            log::error!("main window: {e}");
        }
        self.restyle();
        bring_to_front(self.main.as_ref().unwrap().window());
        // (a page that was there before does not say that it is shown)
        if matches!(page, 0 | 10 | 11) && hidden {
            self.open_servers();
        }
    }

    // ------------------------------------------------------------ a new machine

    /// What the page for a new machine shows.
    fn new_page(&self) -> Option<New<'_>> {
        self.main.as_ref().map(|w| w.global::<New>())
    }

    /// The page for a new machine, on this host if one is given.
    fn open_new(&mut self, host: String, name: String) {
        self.open_main(0);
        // a form that is open, or a machine that is not done, stays as it is
        let open = self.new_page().is_some_and(|n| n.get_open());
        if !open && self.making.as_ref().map_or(true, |m| m.finished()) {
            self.wanted = (host, name);
            self.new_form();
        }
        if self.main.as_ref().is_some_and(|w| w.global::<Nav>().get_asking()) {
            return;
        }
        if let Some(w) = &self.main {
            w.global::<crate::Servers>().set_opened(SharedString::new());
            w.global::<New>().set_open(true);
        }
        self.picked = None;
        self.show_unfinished();
    }

    /// The page of a machine, with what UniFi has for it.
    fn show_machine(&mut self, key: String) {
        let found = key.rsplit_once('/').and_then(|(whole, vmid)| {
            let vmid = vmid.parse().ok()?;
            if whole == care::OWN {
                return Some((whole.to_string(), vmid));
            }
            let h = machines::shown(&self.hosts).find(|h| h.whole() == whole && h.machine(vmid).is_some())?;
            Some((h.id.clone(), vmid))
        });
        let Some((id, vmid)) = found else { return };
        let from = self.come_from();
        self.open_main(0);
        let Some(w) = &self.main else { return };
        w.invoke_visit_machine(key.into());
        if w.global::<Nav>().get_asking() {
            return;
        }
        w.set_came_from(from.as_ref().map(|f| f.title.as_str()).unwrap_or_default().into());
        self.came = from;
        self.close_sheets();
        self.fix = None;
        self.show_entry("", false);
        self.show_servers();
        self.look_at(&(id.clone(), vmid));
        self.show_sheets();
        if self.unifi.is_some() && id != care::OWN {
            self.open_entry(id, vmid);
        }
    }

    /// An empty form, once the servers have said what they offer.
    fn new_form(&mut self) {
        self.making = None;
        let Some(w) = self.new_page() else { return };
        w.set_steps(ModelRc::default());
        w.set_name(SharedString::new());
        w.set_full_name(SharedString::new());
        w.set_dns(SharedString::new());
        w.set_ip(SharedString::new());
        w.set_ip_note(SharedString::new());
        w.set_vmid(SharedString::new());
        w.set_vmid_typed(false);
        w.set_unifi(self.settings.unifi.is_some());
        w.set_message(SharedString::new());
        w.set_affinity(false);
        w.set_setting_affinity(false);
        w.set_cleaning(0);
        w.set_app(0);
        self.show_shares(&w);
        w.set_mac(create::mac_of(random()).into());
        w.set_waiting("Asking your servers what they offer…".into());
        if self.demo {
            return push(Cmd::Places(Ok(create::demo_places())));
        }
        let asked: Vec<(String, String, Arc<Client>)> =
            machines::shown(&self.hosts).filter(|h| h.link == Link::Connected).filter_map(|h| Some((h.id.clone(), h.name.clone(), self.runs.get(&h.id)?.client.clone()))).collect();
        self.rt.spawn(async move {
            let mut places = vec![];
            let mut why = "No host is connected. See the Connections page.".to_string();
            for (id, name, client) in asked {
                match client.places(&id, &name).await {
                    Ok(p) => places.extend(p),
                    Err(e) => {
                        log::warn!("{id}: what it offers: {e}");
                        why = format!("{name}: {}", e.for_people());
                    }
                }
            }
            push(Cmd::Places(if places.is_empty() { Err(why) } else { Ok(places) }));
        });
    }

    fn on_places(&mut self, r: Result<Vec<Place>, String>) {
        if let Ok(places) = &r {
            self.own.extend(places.iter().filter_map(|p| Some((p.key(), p.own?))));
            self.places = places.clone();
        }
        let Some(w) = self.new_page() else { return };
        match r {
            Ok(_) => {
                w.set_places(view::strings(self.places.iter().map(|p| p.label.clone())));
                w.set_place(self.places.iter().position(|p| (&p.host, &p.label) == (&self.wanted.0, &self.wanted.1)).unwrap_or(0) as i32);
                w.set_waiting(SharedString::new());
                self.picked_place();
                // (it may have been set up since, or taken away)
                for id in self.places.iter().map(|p| p.host.clone()).collect::<std::collections::BTreeSet<_>>() {
                    self.check_affinity(&id);
                }
            }
            Err(why) => w.set_waiting(why.into()),
        }
    }

    fn place(&self) -> Option<(New<'_>, &Place)> {
        let w = self.new_page()?;
        let p = self.places.get(w.get_place().max(0) as usize)?;
        Some((w, p))
    }

    fn picked_place(&self) {
        let Some((w, p)) = self.place() else { return };
        view::place(&w, p, &self.settings.ssh_user, self.settings.storages.get(&p.key()));
        self.check_number();
        self.show_affinity();
        w.set_ip(SharedString::new());
        w.set_ip_bad(false);
        w.set_ip_note(SharedString::new());
        let Some(first) = self.first_ip(&p.key()) else {
            w.set_ip_bad(w.get_unifi());
            return w.set_ip_note("No address is suggested, because this host has no first address under Settings > Machine Defaults.".into());
        };
        if self.demo {
            return push(Cmd::Suggested(p.key(), Some(first), None));
        }
        w.set_ip_note("Looking for a free address…".into());
        let place = p.key();
        self.suggest(first, move |ip, unifi| push(Cmd::Suggested(place, ip, unifi)));
    }

    /// Affinity can only be picked where the app may set it.
    fn show_affinity(&self) {
        let Some((w, p)) = self.place() else { return };
        let missing = self.affinity.get(&p.host) == Some(&false);
        w.set_affinity_missing(missing);
        if missing {
            w.set_affinity(false);
        }
    }

    /// Fills in the next free number, or checks the one that the user typed.
    fn check_number(&self) {
        let Some((w, p)) = self.place() else { return };
        w.set_vmid_note(SharedString::new());
        w.set_vmid_bad(false);
        let (host, typed) = (p.host.clone(), w.get_vmid_typed().then(|| w.get_vmid().trim().to_string()));
        let number = typed.as_deref().map(create::valid_number);
        if number == Some(None) {
            w.set_vmid_bad(true);
            return w.set_vmid_note("Type a number from 100 to 999999999, or leave it empty for the next free one.".into());
        }
        if self.demo {
            let used: Vec<u32> = self.hosts.iter().filter(|h| h.id == host).flat_map(|h| h.reading.machines.iter().map(|m| m.vmid)).collect();
            return push(match (typed, number.flatten()) {
                (Some(t), Some(n)) => Cmd::NumberChecked(host, t, !used.contains(&n)),
                _ => Cmd::Number(host, (100..).find(|n| !used.contains(n)).unwrap()),
            });
        }
        let Some(client) = self.runs.get(&host).map(|r| r.client.clone()) else { return };
        self.rt.spawn(async move {
            match (typed, number.flatten()) {
                (Some(t), Some(n)) => {
                    // (Proxmox knows the containers and the machines that this token can't see, too)
                    if let Ok(free) = client.is_free(n).await {
                        push(Cmd::NumberChecked(host, t, free));
                    }
                }
                _ => {
                    if let Ok(n) = client.free_number().await {
                        push(Cmd::Number(host, n));
                    }
                }
            }
        });
    }

    /// Looks for a free address. `done` gets it, and what UniFi said if it is connected.
    fn suggest(&self, first: std::net::Ipv4Addr, done: impl FnOnce(Option<std::net::Ipv4Addr>, Option<Result<(), String>>) + Send + 'static) {
        let (names, starts, mut known) = self.for_suggestion();
        let unifi = self.unifi.as_ref().map(|(_, u)| u.clone());
        self.rt.spawn(async move {
            let mut asked = None;
            if let Some(u) = unifi {
                match u.used().await {
                    Ok(used) => {
                        known.extend(used);
                        asked = Some(Ok(()));
                    }
                    Err(e) => {
                        log::warn!("UniFi: {}", e.text());
                        asked = Some(Err(e.text().to_string()));
                    }
                }
            }
            let ip = tokio::task::spawn_blocking(move || names::suggest(&sys::WindowsDns, first, &starts, &names, &known)).await;
            done(ip.unwrap_or(None), asked);
        });
    }

    /// The names of all machines, where the addresses of the hosts start, and the known addresses.
    fn for_suggestion(&self) -> (Vec<String>, Vec<std::net::Ipv4Addr>, Vec<std::net::Ipv4Addr>) {
        let starts: Vec<_> = self.first_ips().into_values().collect();
        let all = || self.hosts.iter().flat_map(|h| h.reading.machines.iter());
        let names: Vec<String> = all().flat_map(|m| self.settings.names.dns_names(&m.name).into_iter().chain(m.typed.as_ref().map(|(t, _)| t.clone()))).collect();
        let known: Vec<std::net::Ipv4Addr> = all().filter_map(|m| m.guest.address.as_ref()?.parse().ok()).chain(self.hosts.iter().flat_map(|h| h.reading.nodes.iter()).filter_map(|n| n.address.as_ref()?.parse().ok())).chain(self.own.values().copied()).collect();
        (names, starts, known)
    }

    /// Makes both names of the new machine from what is typed.
    fn name_edited(&self) {
        let Some(w) = self.new_page() else { return };
        let names: Vec<String> = self.hosts.iter().flat_map(|h| h.reading.machines.iter().map(|m| m.name.clone())).collect();
        let full = self.settings.names.new_name(&w.get_name(), &names);
        w.set_dns(self.settings.names.dns_name(&full).unwrap_or_default().into());
        w.set_full_name(full.into());
    }

    fn create(&mut self) {
        let Some((w, p)) = self.place() else { return };
        let key = match sys::public_key().and_then(|k| std::fs::read_to_string(k).ok()) {
            _ if self.demo => "ssh-ed25519 AAAA crawlspace".to_string(),
            k => k.unwrap_or_default().trim().to_string(),
        };
        w.set_unifi(self.settings.unifi.is_some());
        let mut plan = view::plan(&w, p, &self.settings.ssh_user, &key, &self.settings.setup);
        let names: Vec<String> = self.hosts.iter().filter(|h| h.id == p.host).flat_map(|h| h.reading.machines.iter().map(|m| m.name.clone())).collect();
        if plan.is_ubuntu() {
            plan.shares = care::picked(&w);
        } else {
            plan.app = None;
        }
        let mut problem = plan.problem(p, &names);
        if w.get_vmid_bad() {
            problem = problem.or(Some(w.get_vmid_note().into()));
        }
        if w.get_affinity() && plan.affinity.is_empty() {
            problem = problem.or(Some("Pick the processors it may run on, or turn Runs on Processors off.".into()));
        }
        let mut affinity_key = String::new();
        if !self.demo && problem.is_none() && !plan.affinity.is_empty() {
            match sys::affinity_key() {
                Ok((file, _)) => affinity_key = file.to_string_lossy().into_owned(),
                Err(e) => {
                    log::error!("key for affinity: {e}");
                    problem = Some("Windows could not make the key that sets the affinity. Logs on the About page say why.".into());
                }
            }
        }
        w.set_message(problem.clone().unwrap_or_default().into());
        if problem.is_some() {
            return;
        }
        // (any host of a cluster can set the affinity for all: the one that answers)
        let server = self.runs.get(&p.host).map(|r| r.client.address()).unwrap_or_default();
        let storage = (p.key(), plan.storage.clone());
        let m = Making { image_storage: p.image_storage(&plan.storage).into(), plan, server, affinity_key, by_hand: None, no_affinity: None, no_shares: vec![], no_app: None, vmid: None, done: 0, failed: None };
        self.making_on = p.host.clone();
        self.settings.storages.insert(storage.0, storage.1);
        self.save();
        self.go_on(m);
    }

    /// Does the steps that are left.
    fn go_on(&mut self, mut m: Making) {
        m.failed = None;
        self.making = Some(m.clone());
        if let Some(w) = self.new_page() {
            w.set_cleaning(0);
        }
        self.show_making();
        if self.demo {
            return demo_step(m);
        }
        let Some(run) = self.runs.get(&self.making_on) else { return };
        let client = run.client.clone();
        let unifi = self.unifi.as_ref().map(|(_, u)| u.clone());
        let nas = self.nas.list.values().map(|o| o.client.clone()).collect();
        self.rt.spawn(make(m, client, Arc::new(sys::WindowsSsh), unifi, nas, |m| push(Cmd::Making(Box::new(m)))));
    }

    fn show_making(&self) {
        let Some(w) = &self.main else { return };
        if let Some(m) = &self.making {
            let server = self.hosts.iter().find(|h| h.id == self.making_on).map_or("the server", |h| h.name.as_str());
            view::making(&w.global::<New>(), m, server);
        }
        view::making_row(&w.global::<Machines>(), self.making.as_ref().filter(|m| !m.finished()));
    }

    fn on_making(&mut self, m: Making) {
        if let Some(run) = self.runs.get(&self.making_on) {
            run.wake.notify_one();
        }
        if m.finished() {
            if let Some(t) = ssh::target(&m.plan.user, &m.plan.dns).filter(|_| m.plan.is_ubuntu()) {
                self.keys.insert(t, KeyState::Works);
            }
            for s in &m.plan.shares {
                self.remember_share(s);
            }
            let (demo, on) = (self.demo, self.making_on.clone());
            if let Some(h) = self.host(&on).filter(|_| demo) {
                machines::demo_made(h, &m.plan);
            }
        }
        if m.finished() {
            self.record(crawlspace::core::history::About::Machine, format!("Created {}", m.plan.name), match (&m.no_app, m.no_shares.is_empty()) {
                (Some(_), _) => "Its app is not installed",
                (_, false) => "Not all of its shares are mounted",
                _ => "",
            }, false);
        } else if let Some(why) = &m.failed {
            self.record(crawlspace::core::history::About::Machine, format!("Creating {}", m.plan.name), why.to_string(), true);
        }
        if m.finished() && !self.new_page().is_some_and(|n| n.get_open()) {
            self.notice(&format!("{} is ready.", m.plan.name), false);
        }
        self.making = Some(m.clone());
        self.note_unfinished(&m);
        self.show_making();
        self.show_state();
    }

    fn open_made(&mut self) {
        let Some(m) = &self.making else { return };
        if let (false, Some(vmid)) = (m.plan.is_ubuntu(), m.vmid) {
            return self.on_click(Click::Console(self.making_on.clone(), vmid));
        }
        if let Some(t) = ssh::target(&m.plan.user, &m.plan.dns).filter(|_| !self.demo) {
            if let Err(e) = sys::powershell(&ssh::open_script(&t, &sys::key_files())) {
                log::error!("PowerShell: {e}");
            }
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
            if self.demo {
                // (as if they were checked already)
                for s in self.servers() {
                    self.seen(&s.target, &crawlspace::net::ubuntu::demo(&s.target, &self.settings.setup.clone()));
                }
            }
            w.on_dismissed(|| click(Click::ClosePanel));
            w.on_settings(|| click(Click::OpenMain(10)));
            w.global::<crate::Watch>().on_open(|key| click(Click::Sheet(sheets::Click::Warning(key.into()))));
            w.on_set_up(|| click(Click::OpenMain(2)));
            w.on_quit(|| click(Click::Quit));
            self.panel = Some(w);
        }
        self.show_state();
        self.warn("");
        self.look_soon();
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
        self.panel_ready = None;
        // (forgets the click on the icon)
        let _ = pressed_outside(HWND::default());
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

    /// Closes the panel once another window has the focus. The first time, Windows makes the window
    /// only a while after `show`, and then the taskbar or its flyout hands the focus to some other
    /// window: so for a moment the panel takes it back, and only a click elsewhere closes it.
    fn check_panel(&mut self) {
        if self.panel_shown.is_none() {
            return;
        }
        let Some(h) = self.panel.as_ref().and_then(|w| hwnd_of(w.window())) else { return };
        let since = *self.panel_ready.get_or_insert_with(Instant::now);
        let front = unsafe { GetForegroundWindow() };
        if pressed_outside(h) {
            return self.hide_panel();
        }
        if since.elapsed() < Duration::from_millis(1500) {
            if front != h {
                let _ = unsafe { SetForegroundWindow(h) };
            }
            self.panel_front = front.0 as isize;
        } else if front != h && front.0 as isize != self.panel_front {
            self.hide_panel();
        } else {
            self.panel_front = front.0 as isize;
        }
    }

    // ------------------------------------------------------------ connections page

    fn edit(&mut self, id: &str) {
        let c = self.settings.connections.iter().find(|c| c.id == id).cloned().unwrap_or_default();
        self.editing = c.id.clone();
        if let Some(w) = &self.main {
            w.set_c_form(if c.id.is_empty() { 0 } else { 2 });
            w.set_c_replacing(false);
            let hosts = c.all_hosts();
            w.set_c_cluster(hosts.len() > 1 || !c.cluster.is_empty());
            w.set_c_hosts_changed(false);
            w.set_c_nameless(SharedString::new());
            let lines = if c.id.is_empty() { vec![] } else { view::host_lines(&hosts, self.hosts.iter().find(|h| h.id == c.id)) };
            w.set_c_hosts(slint::ModelRc::new(slint::VecModel::from(lines)));
            w.set_c_name(c.name.into());
            w.set_c_address_was(c.address.as_str().into());
            w.set_c_address(c.address.into());
            w.set_c_token(SharedString::new());
            w.set_c_message(SharedString::new());
            // (the views of the others close too)
            w.set_u_password(SharedString::new());
            w.set_u_message(SharedString::new());
            w.global::<crate::Shares>().set_password(SharedString::new());
        }
        self.show_state();
    }

    /// Reads the addresses of the hosts, once and when another one is on.
    fn read_own(&mut self, id: &str, reading: &Reading) {
        let on: Vec<String> = reading.nodes.iter().filter(|n| n.online).map(|n| n.name.clone()).collect();
        let Some(run) = self.runs.get(id).filter(|_| self.own_asked.get(id) != Some(&on)) else { return };
        let (client, id) = (run.client.clone(), id.to_string());
        self.own_asked.insert(id.clone(), on);
        self.rt.spawn(async move {
            match client.own_addresses().await {
                Ok(all) => push(Cmd::Own(all.into_iter().map(|(n, a)| (format!("{id}/{n}"), a)).collect())),
                Err(e) => log::warn!("{id}: addresses of the hosts: {e}"),
            }
        });
    }

    /// What a connection leads to, the same whichever host of a cluster answers. The servers of the
    /// user's own list keep the name that all of them have.
    fn whole(&self, id: &str) -> String {
        self.hosts.iter().find(|h| h.id == id).map_or(id, |h| h.whole()).into()
    }

    /// Where the addresses for new machines start: what the user typed, or right after the host.
    fn first_ip(&self, key: &str) -> Option<std::net::Ipv4Addr> {
        let keys = machines::keys_of(&self.hosts, key);
        match keys.iter().find_map(|k| self.settings.first_ips.get(k)) {
            Some(typed) => *typed,
            None => keys.iter().find_map(|k| self.own.get(k)).and_then(|o| names::after(*o)),
        }
    }

    fn first_ips(&self) -> std::collections::BTreeMap<String, std::net::Ipv4Addr> {
        machines::shown(&self.hosts).flat_map(|h| h.reading.nodes.iter().map(move |n| machines::keys_of(&self.hosts, &format!("{}/{}", h.id, n.name)).remove(0))).filter_map(|k| Some((k.clone(), self.first_ip(&k)?))).collect()
    }

    /// Finds out whether the server lets the app set processor affinity.
    fn check_affinity(&self, id: &str) {
        let Some(run) = self.runs.get(id).filter(|_| !self.demo) else { return };
        let (id, address) = (id.to_string(), run.client.address());
        self.rt.spawn_blocking(move || {
            let ready = match sys::affinity_key().map(|(file, _)| ssh::root_args(&address, &file.to_string_lossy(), "version")) {
                Ok(Some(args)) => sys::ssh_quiet(&args).ok().and_then(|(code, said)| ssh::root_state(code, &said)),
                _ => None,
            };
            if let Some(ready) = ready {
                push(Cmd::Affinity(id, ready));
            }
        });
    }

    fn connect_unifi(&mut self) {
        self.unifi = None;
        self.unifi_state = None;
        *self.unifi_now.lock().unwrap() = None;
        let Some(u) = self.settings.unifi.clone().filter(|_| !self.demo) else { return };
        let password = match sys::unprotect(&u.password_enc) {
            Ok(p) => p,
            Err(e) => {
                log::error!("UniFi password: {e}");
                self.unifi_state = Some(Err("The saved password can't be read. Remove the connection and add it again.".into()));
                return;
            }
        };
        let mut pins = PinState::default();
        if !u.fingerprint.is_empty() {
            pins.pinned.insert(u.address.split(':').next().unwrap_or_default().into(), u.fingerprint.clone());
        }
        let pins = Arc::new(Mutex::new(pins));
        self.unifi = Some((pins.clone(), Arc::new(Unifi::new(&u.address, &u.user, &password, pins))));
        self.check_unifi();
    }

    fn check_unifi(&self) {
        if let (Some((_, client)), Some(u)) = (&self.unifi, &self.settings.unifi) {
            let (client, address) = (client.clone(), u.address.clone());
            self.rt.spawn(async move {
                let r = client.used().await;
                push(Cmd::Unifi(address, r.map(|_| ()).map_err(|f| f.text().to_string())));
            });
        }
    }

    fn save_unifi(&mut self) -> Result<(), String> {
        let Some(w) = &self.main else { return Ok(()) };
        let address = clean_address(&w.get_u_address()).map_err(|_| "Type the DNS name of the gateway, such as unifi.lan.")?;
        // (Proxmox has a port of its own, and here none means the usual one)
        let (user, password) = (w.get_u_user().trim().to_string(), w.get_u_password().to_string());
        // (left empty when it is edited: the saved one stays, but goes to no other device)
        let saved = self.settings.unifi.as_ref().filter(|u| password.is_empty() && u.address == address).cloned();
        if user.is_empty() || password.is_empty() && saved.is_none() {
            return Err("Type the user name and the password of the local admin.".into());
        }
        if self.demo {
            return Err("This is the demo. Start Crawlspace without --demo to add your servers.".into());
        }
        let (password_enc, fingerprint) = match saved {
            Some(u) => (u.password_enc, u.fingerprint),
            None => (
                sys::protect(&password).map_err(|e| {
                    log::error!("UniFi password not encrypted: {e}");
                    "Windows could not encrypt the password, so it was not saved.".to_string()
                })?,
                String::new(),
            ),
        };
        w.set_u_password(SharedString::new());
        self.settings.unifi = Some(crawlspace::core::settings::Unifi { address, user, password_enc, fingerprint });
        self.save();
        self.connect_unifi();
        Ok(())
    }

    fn save_connection(&mut self) -> Result<(), String> {
        let Some(w) = &self.main else { return Ok(()) };
        let mut addresses: Vec<String> = vec![];
        if w.get_c_cluster() {
            use slint::Model;
            for (i, h) in w.get_c_hosts().iter().enumerate().filter(|(_, h)| !h.address.trim().is_empty()) {
                let a = clean_address(&h.address).map_err(|e| format!("Host {}: {e}", i + 1))?;
                if !addresses.contains(&a) {
                    addresses.push(a);
                }
            }
            if addresses.is_empty() {
                return Err("Type the DNS name of at least one host, such as pve1.lan.".into());
            }
        } else {
            addresses.push(clean_address(&w.get_c_address())?);
        }
        let address = addresses[0].clone();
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
        c.put_hosts(&addresses);
        c.name = name;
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
        if id == care::OWN {
            return ssh::target(&self.settings.ssh_user, &self.settings.servers.get(vmid as usize)?.address);
        }
        let m = self.hosts.iter().find(|h| h.id == id)?.machine(vmid)?;
        if m.is_nas() {
            return ssh::target(&self.nas_user(m.address()?), m.address()?);
        }
        ssh::target(&self.settings.ssh_user, m.address()?)
    }

    fn open_ssh(&mut self, id: &str, vmid: u32) {
        let Some(t) = self.target(id, vmid) else {
            // no user name yet: that is asked for in the standard setup
            return self.open_main(14);
        };
        self.hide_panel();
        if self.demo {
            return;
        }
        if let Err(e) = sys::powershell(&ssh::open_script(&t, &sys::key_files())) {
            log::error!("PowerShell: {e}");
        }
    }

    /// Remote Desktop, once something answers there: else Windows would only say that it can't
    /// connect, after a while.
    fn open_desktop(&mut self, id: &str, vmid: u32) {
        log::info!("Remote Desktop to machine {vmid}");
        self.hide_panel();
        let Some(m) = self.hosts.iter().find(|h| h.id == id).and_then(|h| h.machine(vmid)).filter(|m| m.can_desktop()) else { return };
        let name = m.address().unwrap_or_default().to_string();
        if self.demo {
            return push(Cmd::Desktop(name, false));
        }
        self.rt.spawn(async move {
            let answers = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect((name.as_str(), 3389))).await.is_ok_and(|c| c.is_ok());
            push(Cmd::Desktop(name, answers));
        });
    }

    fn on_desktop(&mut self, name: String, answers: bool) {
        log::info!("Remote Desktop: {}", if answers { "answers" } else { "no answer" });
        if !answers {
            self.open_main(0);
            return self.notice(&format!("Remote Desktop does not answer at {name}. Turn it on in that Windows: Settings > System > Remote Desktop. Windows Home does not have it."), true);
        }
        self.notice("", false);
        if let Err(e) = sys::remote_desktop(&name) {
            log::error!("Remote Desktop: {e}");
            self.open_main(0);
            self.notice("Remote Desktop did not start on this PC. Logs on the About page say why.", true);
        }
    }

    /// A Proxmox host, as root. The PC's own key counts there if it was put there, else ssh asks
    /// for the password.
    fn open_host(&mut self, name: &str) {
        self.hide_panel();
        let Some(t) = ssh::target("root", name).filter(|_| !self.demo) else { return };
        if let Err(e) = sys::powershell(&ssh::open_script(&t, &sys::key_files())) {
            log::error!("PowerShell: {e}");
        }
    }

    fn put_key(&mut self, id: &str, vmid: u32) {
        let (Some(t), Some(key)) = (self.target(id, vmid), sys::public_key()) else { return };
        if self.demo {
            self.keys.insert(t, KeyState::Works);
            self.show_keys();
            return self.start_job(id, vmid, crawlspace::net::ubuntu::Job::Check);
        }
        let text = std::fs::read_to_string(&key).unwrap_or_default();
        let Some(script) = ssh::put_key_script(&self.settings.ssh_user, &t, &text, &sys::key_files()) else {
            log::error!("the .pub file holds no key");
            self.key_error = "The file of the public key can't be used. Logs on the About page say why.".into();
            return self.show_keys();
        };
        if let Err(e) = sys::powershell(&script) {
            log::error!("PowerShell: {e}");
        }
    }

    /// The servers for the key, as connection and number.
    fn with_ssh(&self) -> Vec<(String, u32)> {
        let machines = machines::shown(&self.hosts).flat_map(|h| h.reading.machines.iter().filter(|m| m.can_ssh() && !m.is_nas()).map(|m| (h.id.clone(), m.vmid)));
        let own = (0..self.settings.servers.len()).map(|i| (care::OWN.to_string(), i as u32));
        machines.chain(own).collect()
    }

    /// Finds out on which servers the key works: on all, or on those where it is not known.
    fn check_keys(&mut self, all: bool) {
        if sys::public_key().is_none() && !self.demo {
            return self.show_keys();
        }
        for (id, vmid) in self.with_ssh() {
            let Some(t) = self.target(&id, vmid) else { continue };
            if self.checking.contains(&t) || !all && self.keys.contains_key(&t) {
                continue;
            }
            if self.demo {
                let state = if t.contains("files") { KeyState::SudoAsks } else if t.contains("web") { KeyState::NotThere } else { KeyState::Works };
                self.keys.entry(t).or_insert(state);
                continue;
            }
            self.checking.push(t.clone());
            self.rt.spawn_blocking(move || {
                let state = match sys::ssh_quiet(&ssh::check_args(&t, sys::imported().map(|k| k.to_string_lossy().into_owned()).as_deref())) {
                    Ok((code, messages)) => ssh::key_state(code, &messages),
                    Err(e) => {
                        log::error!("ssh: {e}");
                        KeyState::NoAnswer
                    }
                };
                push(Cmd::KeyChecked(t, state));
            });
        }
        self.show_keys();
    }

    /// What the Standard Setup says of the key.
    fn show_keys(&self) {
        let Some(w) = &self.main else { return };
        let key = sys::public_key();
        w.set_has_key(key.is_some() || self.demo);
        let mut about = String::new();
        if self.demo {
            about = "Ed25519, made 30 December 2026".into();
        } else if let Some(k) = &key {
            w.set_key_imported(sys::imported().is_some());
            let kind = if sys::imported().is_some() { "Imported" } else if k.ends_with("id_ed25519.pub") { "Ed25519" } else if k.ends_with("id_rsa.pub") { "RSA" } else { "ECDSA" };
            let made = std::fs::metadata(k).and_then(|m| m.modified()).ok().map(|t| chrono::DateTime::<chrono::Local>::from(t).format(", made %-d %B %Y").to_string());
            about = format!("{kind}{}", made.unwrap_or_default());
        }
        let known: Vec<KeyState> = self.with_ssh().iter().filter_map(|(id, vmid)| self.keys.get(&self.target(id, *vmid)?).copied()).collect();
        if !known.is_empty() {
            let works = known.iter().filter(|k| matches!(k, KeyState::Works | KeyState::SudoAsks)).count();
            about += &format!(". Works on {works} of {} server{}", known.len(), if known.len() == 1 { "" } else { "s" });
        }
        w.set_key_details(about.into());
        w.set_ssh_message(self.key_error.as_str().into());
        w.set_ssh_user_bad(!self.settings.ssh_user.is_empty() && !ssh::valid_user(&self.settings.ssh_user));
    }

    // ------------------------------------------------------------ what happens

    fn copied(&mut self) {
        self.copied = Some(Instant::now());
        slint::Timer::single_shot(Duration::from_millis(2100), || push(Cmd::Tick));
    }

    fn on(&mut self, c: Cmd) {
        match c {
            Cmd::TrayClick => self.tray_click(),
            Cmd::Show => self.open_main(10),
            Cmd::Tick => {
                if !self.styled.get() {
                    self.style_frames();
                }
                self.check_panel();
                self.watch();
                self.sheets_tick();
                self.backups_tick();
                if self.copied.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                    self.copied = None;
                    if let Some(w) = &self.main {
                        w.set_c_copied(false);
                        w.set_key_copied(false);
                    }
                    if let Some(w) = self.new_page() {
                        w.set_copied(0);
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
            Cmd::Affinity(id, ready) => {
                self.affinity.insert(id.clone(), ready >= ssh::Root::Processors);
                self.root.insert(id, ready);
                self.show_affinity();
                self.show_state();
            }
            Cmd::Own(all) => {
                self.own.extend(all);
                self.show_state();
            }
            Cmd::Watch(news) => self.on_watch(news),
            Cmd::Backups(d) => self.on_backup(d),
            Cmd::Care(target, news) => self.on_care(target, news),
            Cmd::Unifi(address, r) => {
                let Some(u) = self.settings.unifi.as_mut().filter(|u| u.address == address) else { return };
                if let (Ok(()), Some((pins, _))) = (&r, &self.unifi) {
                    let host = address.split(':').next().unwrap_or_default();
                    let seen = pins.lock().unwrap().pinned.get(host).cloned();
                    if let Some(fp) = seen.filter(|fp| *fp != u.fingerprint) {
                        u.fingerprint = fp;
                        self.save();
                    }
                }
                if let Err(e) = &r {
                    log::warn!("UniFi: {e}");
                }
                // (not with a wrong password again and again: UniFi would lock the user out)
                *self.unifi_now.lock().unwrap() = self.unifi.as_ref().filter(|_| r.is_ok()).map(|(_, u)| u.clone());
                self.unifi_state = Some(r);
                self.show_state();
            }
            Cmd::Suggested(place, ip, unifi) => {
                if let Some((w, _)) = self.place().filter(|(w, p)| p.key() == place && w.get_ip().is_empty()) {
                    w.set_ip(ip.map(|i| i.to_string()).unwrap_or_default().into());
                    w.set_ip_bad(ip.is_none());
                    let note = match (ip, unifi) {
                        (Some(_), Some(Ok(()))) => "A suggestion: it is free in UniFi, and nothing answers there.".to_string(),
                        (Some(_), Some(Err(why))) => format!("A suggestion, but without a look into UniFi. {why}"),
                        (Some(_), None) => "A suggestion: DNS has no name for it and nothing answers there. A reservation without a name can't be seen.".into(),
                        (None, _) => "No free address was found in the range of this host. Type one, or change where the range starts under Settings > Machine Defaults.".into(),
                    };
                    w.set_ip_note(note.into());
                }
            }
            Cmd::Number(host, n) => {
                // (an emptied field stays empty while the user is about to type)
                if let Some((w, _)) = self.place().filter(|(w, p)| p.host == host && !w.get_vmid_typed()) {
                    w.set_vmid(n.to_string().into());
                }
            }
            Cmd::NumberChecked(host, typed, free) => {
                if let Some((w, _)) = self.place().filter(|(w, p)| p.host == host && w.get_vmid_typed() && w.get_vmid().trim() == typed) {
                    w.set_vmid_bad(!free);
                    w.set_vmid_note(if free { format!("{typed} is free.") } else { format!("The VM number {typed} is taken already.") }.into());
                }
            }
            Cmd::Entry(d) => self.on_entry(d),
            Cmd::Nas(d) => {
                self.on_nas(d);
                if self.mark_stopped() {
                    self.show_nas();
                }
            }
            Cmd::People(d) => self.on_people(d),
            Cmd::Update(m) => self.on_update(m),
            Cmd::UpdateTick => self.update_tick(),
            Cmd::Install(v) => self.install_update(&v),
            Cmd::IpChecked(ip, taken) => {
                if let Some(w) = self.new_page().filter(|w| w.get_ip().trim() == ip) {
                    w.set_ip_bad(taken.is_some());
                    w.set_ip_note(taken.map_or("DNS has no name for it and nothing answers there.".into(), |t| t.text()).into());
                }
            }
            Cmd::TakeBack(number) => {
                sys::take_back(number);
                if self.secret == Some(number) {
                    self.secret = None;
                    if let Some(w) = &self.main {
                        w.set_private_copied(false);
                    }
                }
            }
            Cmd::Known(t, known) => {
                self.typed_known.insert(t, (known, Instant::now()));
                self.put_typed();
                self.show_state();
            }
            Cmd::KeyChecked(t, state) => {
                self.checking.retain(|x| x != &t);
                let was = self.keys.insert(t.clone(), state);
                // (the key was just put there: now its updates can be read)
                if state == KeyState::Works && was.is_some_and(|w| w != state) {
                    if let Some(s) = self.servers().into_iter().find(|s| s.target == t) {
                        self.start_job(&s.id, s.vmid, crawlspace::net::ubuntu::Job::Check);
                    }
                }
                self.show_keys();
                self.show_servers();
            }
            Cmd::Import(d) => self.on_import(d),
            Cmd::Desktop(name, answers) => self.on_desktop(name, answers),
            Cmd::KeyMade(r) => {
                self.key_error = match r {
                    Ok(()) => String::new(),
                    Err(e) => {
                        log::error!("key: {e}");
                        "The key could not be made. Logs on the About page say why.".into()
                    }
                };
                self.check_keys(true);
            }
            Cmd::Places(r) => self.on_places(r),
            Cmd::Making(m) => self.on_making(*m),
            Cmd::Tidy(d) => self.on_tidy(d),
            Cmd::Sheet(d) => self.on_sheet(d),
            Cmd::AffinitySet(r) => {
                if let Some(m) = &mut self.making {
                    m.no_affinity = r.err();
                }
                if let Some(w) = self.new_page() {
                    w.set_setting_affinity(false);
                }
                self.show_making();
            }
            Cmd::Click(c) => self.on_click(c),
        }
    }

    fn on_click(&mut self, c: Click) {
        match c {
            Click::Act(id, vmid, a) => self.act(id, vmid, a),
            Click::Entry(c) => self.on_entry_click(c),
            Click::Nas(c) => self.on_nas_click(c),
            Click::People(c) => self.on_people_click(c),
            Click::Sheet(c) => self.on_sheet_click(c),
            Click::SaveUpdates => self.save_updates(),
            Click::CheckUpdates => self.check_updates(),
            Click::InstallUpdate => self.update_now(),
            Click::Licenses => match sys::exe_dir().join("LICENSE") {
                f if f.exists() => sys::open_in_notepad(&f),
                _ => sys::open_url("https://github.com/bakedleo/Crawlspace/blob/main/LICENSE"),
            },
            Click::HostSsh(name) => self.open_host(&name),
            Click::Quick(id, vmid, what) => self.quick(id, vmid, &what),
            Click::WentBack => {
                if let Some(c) = self.came.take() {
                    self.go_back(c);
                }
            }
            Click::Ssh(id, vmid) => self.open_ssh(&id, vmid),
            Click::Desktop(id, vmid) => self.open_desktop(&id, vmid),
            Click::Console(id, vmid) => {
                if let Some(h) = self.hosts.iter().find(|h| h.id == id) {
                    if let Some(m) = h.machine(vmid).filter(|_| !self.demo) {
                        let address = self.runs.get(&id).map_or(h.address.clone(), |r| r.client.address());
                        let port = if address.contains(':') { "" } else { ":8006" };
                        sys::open_url(&format!("https://{address}{port}/?console=KIND&novnc=1&vmid={vmid}&node={}&resize=scale", m.node).replacen("console=KIND", if m.container { "console=lxc" } else { "console=kvm" }, 1));
                    }
                }
                self.hide_panel();
            }
            Click::Address(id, vmid, typed) => {
                let Some(key) = self.hosts.iter().find(|h| h.id == id).map(|h| h.key(vmid)) else { return };
                match typed.trim() {
                    "" => self.settings.addresses.remove(&key),
                    t => self.settings.addresses.insert(key, t.to_lowercase()),
                };
                self.save();
                self.put_typed();
                self.show_state();
            }
            Click::ClosePanel => self.hide_panel(),
            Click::OpenMain(page) => self.open_main(page),
            Click::Quit => {
                if let Some(number) = self.secret.take() {
                    sys::take_back(number);
                }
                let _ = slint::quit_event_loop();
            }
            Click::Way(ways, which, i) => {
                if let Some(o) = self.orders.get_mut().each().into_iter().find(|o| o.ways.name == ways.name) {
                    o.pick(which, i);
                    o.save(&mut self.settings.lists);
                }
                self.save();
                self.show_ways();
                self.show_lists();
            }
            Click::PageShown(page) => {
                self.arrange_again();
                match page {
                    0 => self.open_servers(),
                    10 => {
                        self.sheets.message.clear();
                        self.look_certificates(false);
                        self.open_servers();
                        self.show_sheets();
                    }
                    11 => {
                        self.look_at_all_apps();
                        self.open_servers();
                    }
                    12 => self.open_backups(),
                    13 => self.show_sheets(),
                    8 => self.open_people(),
                    7 => {
                        self.open_people();
                        self.check_servers(false);
                    }
                    2 => {
                        self.read_nas();
                        self.check_unifi();
                        for id in self.settings.connections.iter().map(|c| c.id.clone()).collect::<Vec<_>>() {
                            self.check_affinity(&id);
                        }
                    }
                    _ => {}
                }
            }
            Click::Edit(id) => self.edit(&id),
            Click::Remove(id) => {
                self.remove(&id);
                self.show_state();
            }
            Click::Trust(id) => {
                let used = self.runs.get(&id).map(|r| r.client.address());
                if let Some(c) = self.settings.connections.iter_mut().find(|c| c.id == id) {
                    c.forget_certificate(&used.unwrap_or(c.address.clone()));
                    let c = c.clone();
                    self.connect(&c);
                    if let Some(h) = self.host(&id) {
                        h.link = Link::Connecting;
                    }
                }
                self.show_state();
            }
            Click::Add(cluster) => {
                self.edit("");
                if let Some(w) = &self.main {
                    w.set_c_cluster(cluster);
                    w.set_c_hosts(slint::ModelRc::new(slint::VecModel::from(vec![Default::default(); 2])));
                    w.set_c_form(1);
                }
            }
            Click::AddHost | Click::DropHost(_) => {
                use slint::Model;
                if let Some(w) = &self.main {
                    let mut all: Vec<crate::HostLine> = w.get_c_hosts().iter().collect();
                    match c {
                        Click::DropHost(i) if i < all.len() => drop(all.remove(i)),
                        _ => all.push(Default::default()),
                    }
                    w.set_c_hosts(slint::ModelRc::new(slint::VecModel::from(all)));
                    w.set_c_hosts_changed(true);
                }
            }
            Click::CopyCommand(token) => {
                let suffix = format!("{:04x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() & 0xffff));
                let key = if self.demo { Ok("ssh-ed25519 AAAA crawlspace-affinity".to_string()) } else { sys::affinity_key().map(|(_, public)| public) };
                match key.and_then(|k| sys::copy_text(&proxmox_command(token.then_some(suffix.as_str()), &k))) {
                    Ok(()) => {
                        if let Some(w) = &self.main {
                            w.set_c_copied(true);
                        }
                        if let Some(w) = self.new_page() {
                            w.set_copied(4);
                        }
                        self.copied();
                    }
                    Err(e) => {
                        log::error!("command for the server: {e}");
                        if let Some(w) = &self.main {
                            w.set_c_message("The command could not be copied. Logs on the About page say why.".into());
                        }
                        if let Some(w) = self.new_page() {
                            w.set_message("The command could not be copied. Logs on the About page say why.".into());
                        }
                    }
                }
            }
            Click::Server(c) => self.on_server_click(c),
            Click::EditUnifi => {
                let Some(w) = &self.main else { return };
                let u = self.settings.unifi.as_ref();
                w.set_u_address(u.map(|u| u.address.as_str()).unwrap_or_default().into());
                w.set_u_user(u.map(|u| u.user.as_str()).unwrap_or_default().into());
                w.set_u_password(SharedString::new());
                w.set_u_message(SharedString::new());
                w.set_c_form(if u.is_some() { 6 } else { 5 });
            }
            Click::SaveUnifi => {
                let r = self.save_unifi();
                if let Some(w) = &self.main {
                    if r.is_ok() {
                        w.set_c_form(0);
                    }
                    w.set_u_message(r.err().unwrap_or_default().into());
                }
                self.show_state();
            }
            Click::RemoveUnifi => {
                self.settings.unifi = None;
                self.save();
                self.connect_unifi();
                self.edit("");
            }
            Click::Patterns => {
                let Some(w) = &self.main else { return };
                let p = Pattern { proxmox: w.get_proxmox_pattern().trim().to_lowercase(), dns: w.get_dns_pattern().trim().to_lowercase() };
                let problem = p.problem();
                w.set_pattern_message(problem.unwrap_or_default().into());
                w.set_pattern_hint(view::pattern_hint(&p).into());
                if problem.is_none() {
                    self.settings.names = p.clone();
                    self.settings.names_typed = true;
                    *self.pattern.lock().unwrap() = p;
                    self.save();
                }
            }
            Click::FirstIp(host, typed) => {
                let Some(w) = &self.main else { return };
                let ip = typed.trim().parse::<std::net::Ipv4Addr>().ok().filter(|i| i.is_private());
                w.set_ip_message(if ip.is_none() && !typed.trim().is_empty() { "Type an address of your network, such as 192.168.1.20, or leave it empty." } else { "" }.into());
                match ip {
                    Some(ip) => self.settings.first_ips.insert(host, Some(ip)),
                    None if typed.trim().is_empty() => self.settings.first_ips.insert(host, None),
                    None => return,
                };
                self.save();
            }
            Click::NameEdited => self.name_edited(),
            Click::NumberEdited => {
                let Some(w) = self.new_page() else { return };
                if w.get_vmid_typed() {
                    self.check_number();
                } else {
                    w.set_vmid_bad(false);
                    w.set_vmid_note("It gets the next free number.".into());
                }
            }
            Click::IpEdited => {
                let Some(w) = self.new_page() else { return };
                let ip = w.get_ip().trim().to_string();
                w.set_ip_note(SharedString::new());
                if let (Ok(a), false) = (ip.parse::<std::net::Ipv4Addr>(), self.demo) {
                    self.rt.spawn_blocking(move || push(Cmd::IpChecked(ip, names::taken(&sys::WindowsDns, a))));
                }
            }
            Click::Save => {
                let r = self.save_connection();
                if let (Err(why), Some(w)) = (r, &self.main) {
                    w.set_c_message(why.into());
                }
                self.show_state();
            }
            Click::Import(c) => self.on_import_click(c),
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
            Click::CopyPrivateKey => {
                let text = if self.demo { Ok("a made-up private key\n".to_string()) } else { sys::public_key().ok_or(std::io::ErrorKind::NotFound.into()).and_then(|p| std::fs::read_to_string(p.with_extension(""))) };
                // (as ssh-keygen writes it: Bitwarden and OpenSSH want these line ends)
                match text.map_err(anyhow::Error::from).and_then(|t| sys::copy_secret(&t.replace("\r\n", "\n"))) {
                    Ok(number) => {
                        self.secret = Some(number);
                        if let Some(w) = &self.main {
                            w.set_private_copied(true);
                        }
                        let wait = Duration::from_secs(if self.demo { 5 } else { 60 });
                        slint::Timer::single_shot(wait, move || push(Cmd::TakeBack(number)));
                    }
                    Err(e) => {
                        log::error!("private key not copied: {e}");
                        self.key_error = "The private key could not be copied. Logs on the About page say why.".into();
                        self.show_keys();
                    }
                }
            }
            Click::UserEdited => {
                if let Some(w) = &self.main {
                    self.settings.ssh_user = w.get_ssh_user().trim().to_string();
                }
                self.save();
                self.show_keys();
                self.show_servers();
            }
            Click::PutKey(id, vmid) => self.put_key(&id, vmid),
            Click::Pick(p) => self.on_pick(p),
            Click::Warn => self.save_warn_settings(),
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
            Click::SetupEdited => {
                if let Some(w) = &self.main {
                    let s = &mut self.settings.setup;
                    s.time_zone = w.get_time_zone().trim().into();
                    s.packages = w.get_packages().trim().into();
                    s.security_updates = w.get_security_updates();
                    w.set_setup_message(s.problem().unwrap_or_default().into());
                }
                self.save();
            }
            Click::NewMachine(host, name) => self.open_new(host, name),
            Click::ShowMachine(key) => self.show_machine(key),
            Click::PickedPlace => self.picked_place(),
            Click::PickedOther => {
                if let Some((w, p)) = self.place() {
                    view::place_details(&w, p, &self.settings.ssh_user);
                }
            }
            Click::Core(i) => {
                use slint::Model;
                if let Some(w) = self.new_page() {
                    let cores = w.get_cores();
                    if let Some(on) = cores.row_data(i as usize) {
                        cores.set_row_data(i as usize, !on);
                    }
                }
            }
            Click::CopyLine(which) => {
                if let Some(w) = self.new_page() {
                    match sys::copy_text(&[w.get_mac(), w.get_ip(), w.get_dns()][(which - 1).clamp(0, 2) as usize]) {
                        Ok(()) => {
                            w.set_copied(which);
                            self.copied();
                        }
                        Err(e) => log::error!("clipboard: {e}"),
                    }
                }
            }
            Click::Create => self.create(),
            Click::Tidy(c) => self.on_tidy_click(c),
            Click::CheckAffinity => {
                if let Some(id) = self.place().map(|(_, p)| p.host.clone()) {
                    self.check_affinity(&id);
                }
            }
            Click::SetAffinity => {
                if let (Some(w), Some(m)) = (self.new_page(), self.making.clone().filter(|m| m.finished())) {
                    w.set_setting_affinity(true);
                    self.rt.spawn(async move {
                        let shell: Arc<dyn Ssh> = Arc::new(sys::WindowsSsh);
                        push(Cmd::AffinitySet(set_affinity(&m, &shell).await));
                    });
                }
            }
            Click::CloseNew => {
                if let Some(w) = self.new_page() {
                    w.set_open(false);
                }
            }
            Click::AppAgain => {
                // (it is the last step)
                if let Some(mut m) = self.making.clone().filter(|m| m.finished() && m.no_app.is_some()) {
                    m.no_app = None;
                    m.done -= 1;
                    self.go_on(m);
                }
            }
            Click::OpenMadeApp => {
                if let Some(to) = self.making.as_ref().and_then(|m| m.plan.app?.web(&m.plan.dns)).filter(|_| !self.demo) {
                    sys::open_url(&to);
                }
            }
            Click::Again => {
                if let Some(m) = self.making.clone().filter(|m| m.failed.is_some() && !self.is_cleaning()) {
                    self.go_on(m);
                }
            }
            Click::StartOver => self.new_form(),
            Click::OpenMade => self.open_made(),
            Click::Logs => sys::open_url(&sys::data_dir().to_string_lossy()),
        }
    }

    fn appearance_changed(&mut self) {
        self.save();
        theme::set_appearance(&self.settings.appearance);
        if !self.demo {
            crate::app::shortcuts::sync(theme::icon());
        }
        if let Some(w) = &self.main {
            view::appearance(w, &self.settings.appearance);
        }
        self.restyle();
    }
}

fn click(c: Click) {
    push(Cmd::Click(c));
}

/// The demo takes a moment for each step.
fn demo_step(mut m: Making) {
    slint::Timer::single_shot(Duration::from_millis(1200), move || {
        m.done += 1;
        m.vmid = Some(m.vmid.unwrap_or(104));
        push(Cmd::Making(Box::new(m.clone())));
        if !m.finished() {
            demo_step(m);
        }
    });
}

/// Three bytes that nobody chose.
fn random() -> [u8; 3] {
    use std::hash::{BuildHasher, Hasher};
    let n = std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes();
    [n[0], n[1], n[2]]
}

fn wire_new(main: &MainWindow) {
    let w = main.global::<New>();
    w.on_picked_place(|| click(Click::PickedPlace));
    w.on_picked_other(|| click(Click::PickedOther));
    w.on_toggled_core(|i| click(Click::Core(i)));
    w.on_copy_line(|i| click(Click::CopyLine(i)));
    w.on_vmid_edited(|| click(Click::NumberEdited));
    w.on_name_edited(|| click(Click::NameEdited));
    w.on_ip_edited(|| click(Click::IpEdited));
    w.on_create(|| click(Click::Create));
    w.on_copy_command(|| click(Click::CopyCommand(false)));
    w.on_check_affinity(|| click(Click::CheckAffinity));
    w.on_set_affinity_again(|| click(Click::SetAffinity));
    w.on_cancel(|| click(Click::CloseNew));
    w.on_again(|| click(Click::Again));
    w.on_app_again(|| click(Click::AppAgain));
    w.on_open_app(|| click(Click::OpenMadeApp));
    w.on_start_over(|| click(Click::StartOver));
    w.on_open_it(|| click(Click::OpenMade));
    tidy::wire_new(&w);
    care::wire_new(main);
}

fn wire_ways(w: &MainWindow) {
    let way = |ways| move |which, i| click(Click::Way(ways, which, i));
    w.global::<Machines>().on_way(way(&arrange::MACHINES));
    w.global::<crate::Apps>().on_way(way(&arrange::APPS));
    w.global::<crate::Shares>().on_way(way(&arrange::SHARES));
    w.global::<crate::People>().on_way(way(&arrange::PEOPLE));
    w.global::<crate::Sheets>().on_way(way(&arrange::BACKUPS));
    w.global::<crate::Sheets>().on_searched(|| click(Click::Sheet(sheets::Click::Searched)));
    w.global::<crate::People>().on_searched(|| click(Click::Sheet(sheets::Click::Searched)));
}

fn wire_machines(m: &Machines) {
    m.on_create(|host, name| click(Click::NewMachine(host.into(), name.into())));
    m.on_show(|key| click(Click::ShowMachine(key.into())));
    tidy::wire_machines(m);
    care::wire_machines(m);
    m.on_act(|id, vmid, a| click(Click::Act(id.into(), vmid as u32, a)));
    entry::wire(m);
    m.on_quick(|id, vmid, what| click(Click::Quick(id.into(), vmid as u32, what.into())));
    m.on_host_ssh(|name| click(Click::HostSsh(name.into())));
    m.on_desktop(|id, vmid| click(Click::Desktop(id.into(), vmid as u32)));
    m.on_ssh(|id, vmid| click(Click::Ssh(id.into(), vmid as u32)));
    m.on_address(|id, vmid, t| click(Click::Address(id.into(), vmid as u32, t.into())));
    m.on_console(|id, vmid| click(Click::Console(id.into(), vmid as u32)));
}

fn wire_main(w: &MainWindow) {
    w.on_went_back(|| click(Click::WentBack));
    w.global::<crate::Apps>().on_ssh(|id, vmid| click(Click::Ssh(id.into(), vmid as u32)));
    w.on_page_shown(|p| click(Click::PageShown(p)));
    w.on_edit_connection(|id| click(Click::Edit(id.into())));
    w.on_remove_connection(|id| click(Click::Remove(id.into())));
    w.on_trust_certificate(|id| click(Click::Trust(id.into())));
    w.on_copy_command(|token| click(Click::CopyCommand(token)));
    w.on_add_connection(|cluster| click(Click::Add(cluster)));
    w.on_add_host(|| click(Click::AddHost));
    w.on_drop_host(|i| click(Click::DropHost(i as usize)));
    care::wire(w);
    nas::wire(w);
    copies::wire(w);
    people::wire(w);
    updates::wire(w);
    w.on_open_licenses(|| click(Click::Licenses));
    tidy::wire_main(w);
    sheets::wire(w);
    w.on_edit_unifi(|| click(Click::EditUnifi));
    w.on_save_unifi(|| click(Click::SaveUnifi));
    w.on_remove_unifi(|| click(Click::RemoveUnifi));
    w.on_patterns_edited(|| click(Click::Patterns));
    w.on_first_ip(|host, ip| click(Click::FirstIp(host.into(), ip.into())));
    w.on_save_connection(|| click(Click::Save));
    import::wire(w);
    w.on_make_key(|| click(Click::MakeKey));
    w.on_copy_private_key(|| click(Click::CopyPrivateKey));
    w.on_copy_key(|| click(Click::CopyKey));
    w.on_ssh_user_edited(|| click(Click::UserEdited));
    w.on_set_autostart(|on| click(Click::Autostart(on)));
    w.on_save_appearance(|| click(Click::Appearance));
    w.on_pick_icon(|i| click(Click::Icon(i)));
    w.on_open_link(|to| click(Click::Link(to.into())));
    w.on_setup_edited(|| click(Click::SetupEdited));
    w.on_open_logs(|| click(Click::Logs));
}

/// The button of the mouse that goes back. And a key that nothing on the page has the focus for, as
/// after the page with the pressed button went away, goes to the window.
fn listen(w: &MainWindow) {
    use slint::winit_030::{winit::event::{ElementState, MouseButton, WindowEvent}, EventResult, WinitWindowAccessor};
    let weak = w.as_weak();
    w.window().on_winit_window_event(move |window, e| {
        match e {
            WindowEvent::MouseInput { state, button: MouseButton::Back, .. } => {
                if let (ElementState::Pressed, Some(w)) = (state, weak.upgrade()) {
                    w.invoke_press_back();
                }
                return EventResult::PreventDefault;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let nobody = i_slint_core::window::WindowInner::from_pub(window).focus_item.borrow().upgrade().is_none();
                if let (true, Some(w)) = (nobody, weak.upgrade()) {
                    w.invoke_take_keys();
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });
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

/// Whether a mouse button went down since the last call, or is down, outside of a window.
fn pressed_outside(h: HWND) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    let (mut at, mut r) = (Default::default(), Default::default());
    unsafe {
        let pressed = [VK_LBUTTON, VK_RBUTTON].map(|k| GetAsyncKeyState(k.0 as i32) != 0).contains(&true);
        pressed && GetCursorPos(&mut at).is_ok() && GetWindowRect(h, &mut r).is_ok() && !(r.left..r.right).contains(&at.x) | !(r.top..r.bottom).contains(&at.y)
    }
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
