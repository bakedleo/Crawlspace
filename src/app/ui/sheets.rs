//! The pages that are made of lines (core/pages.rs): which of them are open, what they show, and
//! what the clicks on them do.

use super::care::{One, OWN};
use super::*;
use crate::{Servers, Shares, Sheets};
use crawlspace::core::apps::{App as One_, Details, Kind as AppKind, Power, State as AppState};
use crawlspace::core::hardware::{affinity, snapshot_name, Wish};
use crawlspace::core::health::{places, Made, Version, KEEP, STAYS, STAYS_FIRST};
use crawlspace::core::history::{About, Event, History};
use crawlspace::core::machines::Machine;
use crawlspace::core::pages;
use crawlspace::core::sheet::{ic, Line, Sheet};
use crawlspace::core::ubuntu::MountState;
use crawlspace::core::watch::{Item, Place as Spot, Space, State as Is};
use crawlspace::core::weekly;
use crawlspace::net::hardware::{self, Look as Seen, Machine as Ground};
use crawlspace::net::ubuntu::{self, Job};
use std::collections::{BTreeMap, BTreeSet};

/// A machine: the connection and its number.
pub type Who = (String, u32);

/// A page above the one of the menu.
#[derive(Debug, Clone, PartialEq)]
pub enum At {
    Hardware(Who),
    Disk(Who, String),
    Number(Who),
    Host(Who),
    Snapshots(Who),
    /// Its backups.
    Kept(Who),
    /// A Proxmox host: the connection, and what Proxmox calls it.
    Place(String, String),
    /// The server as user@host.
    App(String, AppKind, String),
    Nas(String),
    Older(String, String),
    Group(String, String, Made),
    Weekly,
    History,
    Dismissed,
    Node(String, String),
    /// The datasets without a backup.
    AddBackup,
}

/// What is done with a machine.
#[derive(Debug, Clone)]
pub enum Task {
    /// The settings, and whether it restarts for them.
    Save(Wish, bool),
    Certificates,
    Disk(String, Option<u64>, Option<String>),
    Number(u32),
    Move(String, Option<String>),
    Take(String),
    Drop(String),
    GoBack(String),
    BackUp(String),
    Restore(String),
    Nightly(Option<String>),
}

impl Task {
    pub(super) fn busy(&self) -> &'static str {
        match self {
            Task::Save(_, true) => "Saving, and then it restarts…",
            Task::Save(..) => "Saving…",
            Task::Certificates => "Renewing the certificates…",
            Task::Disk(_, _, Some(_)) => "Moving the disk. This can take long…",
            Task::Disk(..) => "Making the disk larger…",
            Task::Number(_) => "Changing the number…",
            Task::Move(..) => "Moving to the other host. This can take long…",
            Task::Take(_) => "Taking the snapshot…",
            Task::Drop(_) => "Deleting the snapshot…",
            Task::GoBack(_) => "Going back to the snapshot…",
            Task::BackUp(_) => "Backing up. This can take long…",
            Task::Restore(_) => "Restoring the backup. This can take long…",
            Task::Nightly(Some(_)) => "Setting up the nightly backup…",
            Task::Nightly(None) => "Turning the nightly backup off…",
        }
    }

    /// What the history says.
    fn did(&self, name: &str) -> (About, String) {
        match self {
            Task::Save(..) => (About::Machine, format!("Changed the Hardware of {name}")),
            Task::Certificates => (About::Machine, format!("Renewed the Secure Boot Certificates of {name}")),
            Task::Disk(_, _, Some(to)) => (About::Disk, format!("Moved a Disk of {name} to {to}")),
            Task::Disk(_, size, _) => (About::Disk, format!("Made a Disk of {name} Larger{}", size.map(|s| format!(", to {s} GB")).unwrap_or_default())),
            Task::Number(n) => (About::Machine, format!("Gave {name} the Number {n}")),
            Task::Move(to, _) => (About::Machine, format!("Moved {name} to {to}")),
            Task::Take(_) => (About::Backup, format!("Took a Snapshot of {name}")),
            Task::Drop(_) => (About::Backup, format!("Deleted a Snapshot of {name}")),
            Task::GoBack(_) => (About::Backup, format!("Took {name} Back to a Snapshot")),
            Task::BackUp(_) => (About::Backup, format!("Backed Up {name}")),
            Task::Restore(_) => (About::Backup, format!("Restored {name} from a Backup")),
            Task::Nightly(on) => (About::Backup, format!("Turned the Nightly Backup of {name} {}", if on.is_some() { "On" } else { "Off" })),
        }
    }
}

/// The updates of a Proxmox host.
#[derive(Default)]
struct Node {
    packages: Option<Result<Vec<String>, String>>,
    restart: bool,
    log: Vec<String>,
    busy: bool,
}

/// A dataset that goes once the servers have let go of it.
struct Dropping {
    nas: String,
    id: String,
    /// The servers that still have to answer.
    wait: Vec<String>,
    problems: Vec<String>,
}

/// Where the user was before the page of a machine opened.
pub struct Came {
    page: i32,
    /// How far it was scrolled.
    at: f32,
    opened: SharedString,
    stack: Vec<At>,
    pub title: String,
}

#[derive(Default)]
pub struct State {
    pub(super) stack: Vec<At>,
    /// Another one for each page that opens.
    number: i32,
    looks: HashMap<Who, Result<Seen, String>>,
    asking: BTreeSet<Who>,
    /// What is done with a machine now, in words.
    pub(super) working: HashMap<Who, String>,
    /// Secure Boot has the old certificates; true: it is Windows.
    old: BTreeMap<Who, bool>,
    /// The machines whose certificates are renewed one after another.
    renewing: Vec<Who>,
    certificates_at: Option<Instant>,
    /// What is picked on the page that is open.
    wish: Option<Wish>,
    to: (usize, usize),
    typed: String,
    free: Option<bool>,
    naming: Option<String>,
    storage: usize,
    // one app
    details: Option<Details>,
    follow: bool,
    copied: bool,
    reading: bool,
    // TrueNAS
    temps: BTreeMap<String, BTreeMap<String, i64>>,
    versions: HashMap<(String, String), Vec<Version>>,
    /// Lines whose button was pressed.
    pressed: Vec<(String, String)>,
    tidy_at: Option<Instant>,
    dropping: Option<Dropping>,
    nodes: HashMap<(String, String), Node>,
    pub(super) message: String,
    message_bad: bool,
    pub history: History,
    /// The servers that are updated by the weekly plan now.
    pub weekly: Vec<String>,
}

pub enum Done {
    Look(Who, Box<Result<Seen, String>>),
    Step(Who, String),
    /// With a note for the user.
    Worked(Who, Task, Result<String, String>),
    Certificates(Vec<(Who, bool)>),
    Free(String, bool),
    Details(At, bool, Option<Details>),
    Temperatures(String, BTreeMap<String, i64>),
    Versions(String, String, Result<Vec<Version>, String>),
    Dropped(String, String, usize, Option<String>),
    /// After a button on the page of a TrueNAS.
    Nas(String, String, Result<Box<crawlspace::core::nas::Reading>, String>),
    /// How many went, and if they were for a backup.
    Tidied(String, usize, bool),
    Opened(Option<String>),
    Deleted(String, String, Result<(), String>, Option<Box<crawlspace::core::nas::Reading>>),
    Node(String, String, Result<(Vec<String>, bool), String>),
    NodeLine(String, String, String),
    Upgraded(String, String, Result<(), String>),
    File(Option<Result<String, String>>),
    Loaded(Option<Result<String, String>>),
}

pub enum Click {
    Act(String, String),
    Open(String),
    Pick(String, usize),
    Switch(String, bool),
    Type(String, String),
    Tool,
    Save(bool),
    Back,
    CloseNotice,
    /// The pages close that are open under this number.
    Close(i32),
    /// A warning in the panel, by its key.
    Warning(String),
    /// The page of an app, or its web page.
    App(String, u32, bool, String, bool),
    Delete(bool),
    SaveFile,
    LoadFile,
    Searched,
}

pub fn wire(w: &MainWindow) {
    let send = |c| click(super::Click::Sheet(c));
    let g = w.global::<Sheets>();
    g.on_act(move |k, a| send(Click::Act(k.into(), a.into())));
    g.on_opened(move |k| send(Click::Open(k.into())));
    g.on_picked(move |k, i| send(Click::Pick(k.into(), i.max(0) as usize)));
    g.on_switched(move |k, on| send(Click::Switch(k.into(), on)));
    g.on_typed(move |k, t| send(Click::Type(k.into(), t.into())));
    g.on_tool(move |_| send(Click::Tool));
    g.on_save(move |main| send(Click::Save(main)));
    g.on_back(move || send(Click::Back));
    g.on_close_notice(move || send(Click::CloseNotice));
    let weak = w.as_weak();
    // (handled a moment later, when another page may be open already)
    g.on_close(move || if let Some(w) = weak.upgrade() { send(Click::Close(w.global::<Sheets>().get_number())) });
    let apps = w.global::<crate::Apps>();
    apps.on_open(move |id, vmid, c, app| send(Click::App(id.into(), vmid as u32, c, app.into(), false)));
    apps.on_web(move |id, vmid, c, app| send(Click::App(id.into(), vmid as u32, c, app.into(), true)));
    w.global::<Shares>().on_delete_it(move |now| send(Click::Delete(now)));
    w.global::<Shares>().on_searched(move || send(Click::Searched));
    w.global::<Machines>().on_searched(move || send(Click::Searched));
    w.on_save_file(move || send(Click::SaveFile));
    w.on_load_file(move || send(Click::LoadFile));
}

pub(super) fn done(d: Done) {
    push(Cmd::Sheet(d));
}

fn short(address: &str) -> String {
    super::watch::short(address).into()
}

/// Asks the script that the command of the Connections page put on a Proxmox host. `line` gets
/// each line as it comes.
pub(super) async fn root(address: String, ask: String, limit: u64, line: impl Fn(&str) + Send + 'static) -> Result<String, String> {
    let work = tokio::task::spawn_blocking(move || {
        let (file, _) = sys::affinity_key().map_err(|e| {
            log::error!("key for the host: {e}");
            "Windows could not read the key for the Proxmox servers. Logs on the About page say why.".to_string()
        })?;
        let args = ssh::root_args(&address, &file.to_string_lossy(), &ask).ok_or("This host has no address that SSH can use.")?;
        sys::WindowsSsh.follow(&args, "", Duration::from_secs(limit), &mut |l| line(l)).map_err(|e| {
            log::error!("ssh: {e}");
            "Windows could not start ssh. It is the optional feature called OpenSSH Client.".to_string()
        })
    });
    let said = work.await.map_err(|_| "It ended before it was done.".to_string())??;
    match said.code {
        Some(0) => Ok(said.output),
        Some(2) => Err("This needs the newer command. Copy it on the Connections page and run it on the Proxmox host again.".into()),
        Some(255) | None => {
            log::warn!("host: {}", said.messages);
            Err("The host does not let Crawlspace in by SSH. Copy the command on the Connections page and run it on the Proxmox host again.".into())
        }
        code => {
            log::warn!("host: {code:?} {}", said.messages);
            let last: String = said.messages.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("Logs on the About page say why.").trim().chars().take(260).collect();
            Err(format!("Proxmox says: {last}"))
        }
    }
}

/// Does it, and gives back what is good to know.
async fn work(m: &Ground, t: &Task, address: String, say: &(dyn Fn(&str) + Send + Sync)) -> Result<String, String> {
    match t {
        Task::Save(w, restart) => {
            let now = m.look(&[]).await?;
            if w.affinity != now.hardware.affinity {
                let cpus = if w.affinity.is_empty() { "all".to_string() } else { w.affinity.clone() };
                root(address, format!("affinity {} {cpus}", m.vmid), 120, |_| {}).await?;
            }
            m.change(&now.hardware.changes(w)).await?;
            if *restart && now.running {
                say("Restarting…");
                m.restart().await.map_err(|why| format!("It is saved, but the machine did not restart. {why}"))?;
            }
        }
        Task::Certificates => m.renew_certificates(say).await?,
        Task::Disk(slot, size, to) => {
            if let Some(gb) = size {
                say("Making the disk larger…");
                m.grow(slot, *gb).await?;
            }
            if let Some(to) = to {
                say("Moving the disk. This can take long…");
                m.move_disk(slot, to).await?;
            }
        }
        Task::Number(n) => {
            let nightly = m.look(&[]).await.ok().and_then(|l| l.nightly);
            let mut note = m.renumber(*n, say).await?;
            // (the plan names the machine by its number)
            if let Some((to, _)) = nightly {
                say("Setting up its nightly backup…");
                let (new, old) = (root(address.clone(), format!("backup {n} on {to}"), 120, |_| {}).await, root(address, format!("backup {} off", m.vmid), 120, |_| {}).await);
                if let Err(why) = old {
                    log::info!("old plan of {}: {why}", m.vmid);
                }
                if let Err(why) = new {
                    note += &format!("{}Its nightly backup is off now, turn it on again. {why}", if note.is_empty() { "" } else { ". " });
                }
            }
            return Ok(note);
        }
        Task::Move(to, storage) => m.migrate(to, storage.as_deref()).await?,
        Task::Take(name) => m.take(name).await?,
        Task::Drop(name) => m.drop_snapshot(name).await?,
        Task::GoBack(name) => m.go_back(name).await?,
        Task::BackUp(to) => m.back_up(to).await?,
        Task::Restore(b) => m.restore(b, say).await?,
        Task::Nightly(Some(to)) => return root(address, format!("backup {} on {to}", m.vmid), 120, |_| {}).await.map(|_| String::new()),
        Task::Nightly(None) => return root(address, format!("backup {} off", m.vmid), 120, |_| {}).await.map(|_| String::new()),
    }
    Ok(String::new())
}

/// The demo: what it would leave behind.
fn made_up(l: &mut Seen, t: &Task) {
    use crawlspace::core::hardware::{Backup, Certificates, Snapshot};
    let now = chrono::Utc::now().timestamp();
    match t {
        Task::Save(w, _) => (l.hardware.cpus, l.hardware.memory, l.hardware.affinity, l.hardware.onboot) = (w.cpus, w.memory, w.affinity.clone(), w.onboot),
        Task::Certificates => l.hardware.certificates = Certificates::New,
        Task::Disk(slot, size, to) => {
            for d in l.hardware.disks.iter_mut().filter(|d| d.slot == *slot) {
                d.size = size.map_or(d.size, |s| s << 30);
                d.storage = to.clone().unwrap_or(d.storage.clone());
            }
        }
        Task::Take(name) => l.snapshots.insert(0, Snapshot { name: name.clone(), at: now, text: String::new() }),
        Task::Drop(name) => l.snapshots.retain(|s| s.name != *name),
        Task::BackUp(to) => l.backups.insert(0, Backup { id: format!("{to}:backup/{now}"), at: now, size: 21 << 30, protected: false }),
        Task::Nightly(to) => l.nightly = to.clone().map(|t| (t, "03:00".into())),
        Task::Number(_) | Task::Move(..) | Task::GoBack(_) | Task::Restore(_) => {}
    }
}

impl App {
    fn machine_of(&self, who: &Who) -> Option<&Machine> {
        self.hosts.iter().find(|h| h.id == who.0)?.machine(who.1)
    }

    pub(super) fn name_of(&self, who: &Who) -> String {
        self.machine_of(who).map_or(format!("VM {}", who.1), |m| m.name.clone())
    }

    /// Where a machine is changed.
    fn ground(&self, who: &Who) -> Option<Ground> {
        Some(Ground { client: self.runs.get(&who.0)?.client.clone(), node: self.machine_of(who)?.node.clone(), vmid: who.1 })
    }

    /// The machine whose page is open.
    fn opened_machine(&self) -> Option<Who> {
        let w = self.main.as_ref().filter(|w| w.get_page() == 0)?;
        self.by_place(&w.get_opened())
    }

    /// From "whole/number".
    fn by_place(&self, key: &str) -> Option<Who> {
        let (whole, vmid) = key.rsplit_once('/')?;
        let vmid = vmid.parse().ok()?;
        let h = machines::shown(&self.hosts).find(|h| h.whole() == whole && h.machine(vmid).is_some())?;
        Some((h.id.clone(), vmid))
    }

    fn server_of(&self, who: &Who) -> Option<One> {
        self.servers().into_iter().find(|s| (&s.id, s.vmid) == (&who.0, who.1))
    }

    /// What Ubuntu says of its first drive.
    fn drive_of(&self, who: &Who) -> Option<Space> {
        let s = self.server_of(who)?;
        self.watch.drives(&s.target)?.iter().find(|d| d.name == "/").cloned()
    }

    /// The apps of a server, as they were seen last.
    pub fn apps_of(&self, target: &str) -> Option<&Vec<One_>> {
        self.care.get(target).and_then(|c| c.report()).and_then(|r| r.apps.as_ref()).or(self.watch.apps.get(target))
    }

    // ------------------------------------------------------------ which page is open

    /// Opens a page above the one that is there.
    pub fn open_sheet(&mut self, at: At) {
        let s = &mut self.sheets;
        if s.stack.last() == Some(&at) {
            return;
        }
        s.stack.push(at);
        self.entered();
    }

    /// The page on the top is another one now.
    fn entered(&mut self) {
        let s = &mut self.sheets;
        s.number += 1;
        (s.wish, s.to, s.free, s.naming, s.storage, s.details, s.follow, s.copied) = (None, (0, 0), None, None, 0, None, false, false);
        s.typed.clear();
        s.message.clear();
        match s.stack.last().cloned() {
            Some(At::Hardware(who) | At::Disk(who, _) | At::Host(who) | At::Snapshots(who)) => self.look_at(&who),
            Some(At::Kept(who)) => {
                self.look_at(&who);
                if let Some(Ok(l)) = self.sheets.looks.get(&who) {
                    self.sheets.storage = l.nightly.as_ref().and_then(|(n, _)| l.backup_stores.iter().position(|s| s == n)).unwrap_or(0);
                }
            }
            Some(At::Number(who)) => {
                self.sheets.typed = who.1.to_string();
                self.look_at(&who);
            }
            Some(at @ At::App(..)) => self.read_app(at, true),
            Some(At::Nas(a)) => self.read_temperatures(&a),
            Some(At::Older(nas, id)) => self.read_versions(&nas, &id),
            Some(At::Node(conn, node)) => self.ask_node(&conn, &node),
            _ => {}
        }
        self.show_sheets();
    }

    fn back(&mut self) {
        self.sheets.stack.pop();
        if self.sheets.stack.is_empty() {
            self.sheets.message.clear();
            self.sheets.number += 1;
            self.show_state();
        } else {
            self.entered();
        }
    }

    pub(super) fn close_sheets(&mut self) {
        if !self.sheets.stack.is_empty() {
            self.sheets.stack.clear();
            self.sheets.message.clear();
            self.show_sheets();
        }
    }

    fn title_of(at: &At) -> &'static str {
        match at {
            At::Hardware(_) => "Hardware",
            At::Disk(..) => "Disk",
            At::Number(_) => "VM Number",
            At::Host(_) => "Host",
            At::Snapshots(_) => "Snapshots",
            At::Kept(_) => "Backups",
            At::Place(..) => "Host",
            At::App(..) => "App",
            At::Nas(_) => "TrueNAS",
            At::Older(..) | At::Group(..) => "Older Versions",
            At::Weekly => "Weekly Updates",
            At::History => "What Crawlspace Did",
            At::Dismissed => "Dismissed Warnings",
            At::Node(..) => "Updates",
            At::AddBackup => "Add a Dataset",
        }
    }

    /// What a page is called where Back leads to it.
    fn page_name(&self, at: &At) -> String {
        match at {
            At::App(_, kind, id) => crawlspace::core::apps::name(id, *kind).to_string(),
            At::Nas(a) => short(a),
            At::Place(conn, node) => self.hosts.iter().find(|h| h.id == *conn).map_or(node.clone(), |h| pages::host_name(h, node)),
            at => Self::title_of(at).into(),
        }
    }

    /// The page that Back leads to.
    fn below(&self) -> String {
        let s = &self.sheets.stack;
        if s.len() > 1 {
            return self.page_name(&s[s.len() - 2]);
        }
        self.name_of_page()
    }

    /// What is open below the pages that are made of lines.
    fn name_of_page(&self) -> String {
        let Some(w) = &self.main else { return String::new() };
        let g = w.global::<Servers>();
        match w.get_page() {
            10 => "Overview".into(),
            11 => "Apps".into(),
            12 => "Backups".into(),
            13 => "Settings".into(),
            14 => "Machine Defaults".into(),
            7 if self.nas.is_open() => w.global::<Shares>().get_title().into(),
            7 => "Shares".into(),
            _ if w.get_opened().is_empty() => "Machines".into(),
            _ => match g.get_inside() {
                7 => g.get_now().system.into(),
                9 => "Apps".into(),
                _ => self.opened_machine().map_or(g.get_now().name.into(), |who| self.name_of(&who)),
            },
        }
    }

    /// Opens the page of a machine, and keeps where the user was: Back leads there again.
    pub fn come_from(&mut self) -> Option<Came> {
        let w = self.main.as_ref().filter(|w| w.window().is_visible() && self.panel_shown.is_none())?;
        let (page, stack) = (w.get_page(), self.sheets.stack.clone());
        let title = match stack.last() {
            Some(at) => self.page_name(at),
            None if matches!(page, 10 | 11) => self.name_of_page(),
            _ => return None,
        };
        Some(Came { page, at: w.global::<Nav>().get_at(), opened: w.get_opened(), stack, title })
    }

    pub fn go_back(&mut self, c: Came) {
        let Some(w) = &self.main else { return };
        w.invoke_go(c.page);
        w.set_opened(c.opened);
        w.global::<Nav>().set_at(c.at);
        if !c.stack.is_empty() {
            self.sheets.stack = c.stack;
            self.entered();
        }
        self.show_state();
    }

    pub fn say_sheet(&mut self, text: &str, bad: bool) {
        (self.sheets.message, self.sheets.message_bad) = (text.into(), bad);
        // (the page may be closed by now)
        if self.sheets.stack.is_empty() && !text.is_empty() {
            if self.main.as_ref().is_some_and(|w| w.get_page() == 7) {
                self.say_nas(text, bad);
            } else if !self.on_backups() && !self.on_overview() {
                self.notice(text, bad);
            }
        }
        self.show_sheets();
    }

    pub(super) fn on_overview(&self) -> bool {
        self.main.as_ref().is_some_and(|w| w.get_page() == 10)
    }

    /// Writes down what was done.
    pub fn record(&mut self, about: About, title: impl Into<String>, text: impl Into<String>, failed: bool) {
        self.sheets.history.add(Event { at: chrono::Utc::now().timestamp(), about, title: title.into(), text: text.into(), failed });
        if !self.demo {
            if let Err(e) = self.sheets.history.save(&sys::config_dir().join("history.json")) {
                log::error!("history not saved: {e}");
            }
        }
    }

    // ------------------------------------------------------------ what they show

    /// Puts the open page, the overview and the lines on the page of a machine into the window.
    pub fn show_sheets(&self) {
        self.show_menu();
        let Some(w) = &self.main else { return };
        let g = w.global::<Sheets>();
        w.global::<Servers>().set_weekly(if self.settings.weekly.on { format!("On. {}", self.settings.weekly.when()) } else { "Off. Ubuntu servers can be updated each week by themselves".into() }.into());
        if w.get_page() == 10 {
            let page = view::sheet(&g.get_overview(), &self.overview(), "");
            g.set_overview(crate::SheetPage { notice: if self.sheets.stack.is_empty() { self.sheets.message.as_str() } else { "" }.into(), notice_bad: self.sheets.message_bad, ..page });
        }
        if w.get_page() == 13 {
            g.set_settings(view::sheet(&g.get_settings(), &self.settings_page(), ""));
        }
        if w.get_page() == 12 {
            let here = self.sheets.stack.is_empty();
            let now = self.backups_page();
            g.set_finds(now.lines.iter().any(|l| ["copy ", "vm ", "fits "].iter().any(|k| l.key.starts_with(k))));
            let page = view::sheet(&g.get_backups(), &now, "");
            g.set_backups(crate::SheetPage { notice: if here { self.sheets.message.as_str() } else { "" }.into(), notice_bad: self.sheets.message_bad, ..page });
        }
        let of = self.opened_machine();
        let (live, hardware, kept) = match of.as_ref().and_then(|who| Some((who, self.machine_of(who)?))) {
            None => Default::default(),
            Some((who, m)) => {
                let look = self.sheets.looks.get(who).and_then(|l| l.as_ref().ok());
                let (mut hardware, mut kept) = (pages::machine_hardware(look), pages::machine_kept(look));
                if let Some(busy) = self.sheets.working.get(who) {
                    hardware.iter_mut().chain(&mut kept).for_each(|l| l.sub = busy.trim_end_matches('…').into());
                }
                (pages::live(m, self.drive_of(who).as_ref(), pages::limit(&self.settings.warn)).into_iter().collect::<Vec<_>>(), hardware, kept)
            }
        };
        if let Some(all) = view::lines(&g.get_live(), &live) {
            g.set_live(all);
        }
        if let Some(all) = view::lines(&g.get_machine_hardware(), &hardware) {
            g.set_machine_hardware(all);
        }
        if let Some(all) = view::lines(&g.get_machine_kept(), &kept) {
            g.set_machine_kept(all);
        }
        let Some(at) = self.sheets.stack.last() else {
            if g.get_open() {
                g.set_open(false);
                g.set_number(self.sheets.number);
            }
            return;
        };
        let now = self.build(at);
        // (a page that opens has lines of its own)
        let was = if g.get_number() == self.sheets.number { g.get_now() } else { Default::default() };
        let page = view::sheet(&was, &now, &self.below());
        g.set_now(crate::SheetPage { notice: self.sheets.message.as_str().into(), notice_bad: self.sheets.message_bad, ..page });
        g.set_number(self.sheets.number);
        g.set_open(true);
    }

    /// The counts in the menu, and the line that says how it is, there and on the tray icon.
    pub fn show_menu(&self) {
        let problems = self.told_items().iter().filter(|i| i.state == Is::Bad).count();
        let (dot, text) = machines::with_problems(overview(&self.hosts), problems);
        tray::set_status(dot, &text);
        let all = [self.main.as_ref().map(|w| w.global::<Machines>()), self.panel.as_ref().map(|w| w.global::<Machines>())];
        for m in all.into_iter().flatten() {
            m.set_state(dot as i32);
            m.set_state_text(text.as_str().into());
        }
        let Some(w) = &self.main else { return };
        let g = w.global::<Nav>();
        let count = |n: usize| SharedString::from(if n > 0 { n.to_string() } else { String::new() });
        g.set_problems(count(problems));
        let updates: u32 = self.servers().iter().filter_map(|s| self.care.get(&s.target)?.report()?.updates).sum();
        g.set_updates(if updates > 0 { format!("{updates} update{}", if updates == 1 { "" } else { "s" }) } else { String::new() }.into());
        g.set_updates_brief(count(updates as usize));
        let bad = |a: &&One_| a.sick || matches!(a.state, AppState::Failed | AppState::Lost);
        g.set_apps(count(self.servers().iter().filter_map(|s| self.apps_of(&s.target)).flatten().filter(bad).count()));
        g.set_backups(if self.backups_run() { "Running" } else { "" }.into());
    }

    fn settings_page(&self) -> Sheet {
        use crawlspace::core::appearance::{ThemeMode, DEFAULT_SCHEME};
        use crawlspace::core::icon::ICONS;
        let (s, a) = (&self.settings, &self.settings.appearance);
        let theme = match a.theme { ThemeMode::Windows => "Follows Windows", ThemeMode::Light => "Light", ThemeMode::Dark => "Dark" };
        let scheme = if a.match_icon { &a.icon } else { &a.scheme };
        let colors = match ICONS.iter().find(|i| i.id == scheme.as_str()).filter(|_| scheme != DEFAULT_SCHEME) {
            Some(i) => format!("the colors of the {} icon", i.name),
            None => "neutral colors".into(),
        };
        let (update, newer) = self.update.line();
        pages::settings(&pages::Set {
            hosts: &self.hosts,
            nas: (self.nas.list.len(), self.nas.list.values().filter(|o| o.answers() || o.reading.is_none() && o.is_reading()).count()),
            unifi: s.unifi.as_ref().map(|_| self.unifi_state.as_ref().map(|r| r.is_ok())),
            weekly: s.weekly.on,
            warn: s.warn.clone(),
            autostart: self.main.as_ref().is_some_and(|w| w.get_autostart()),
            look: format!("{theme}, {colors}"),
            update,
            newer,
            version: crawlspace::VERSION,
        })
    }

    fn waiting(&self, at: &At, why: Option<&String>) -> Sheet {
        let l = match why {
            None => Line::row("reading", ic::CLOCK, "Asking Proxmox…", ""),
            Some(why) => Line::row("reading", ic::WARNING, "Proxmox Did Not Answer", why.trim_end_matches('.')).bad(true),
        };
        Sheet { title: Self::title_of(at).into(), lines: vec![l], ..Default::default() }
    }

    fn build(&self, at: &At) -> Sheet {
        let s = &self.sheets;
        let busy = |who: &Who| s.working.get(who).map(String::as_str);
        if let At::Hardware(who) | At::Disk(who, _) | At::Number(who) | At::Host(who) | At::Snapshots(who) | At::Kept(who) = at {
            let look = match s.looks.get(who) {
                Some(Ok(l)) => l,
                other => return self.waiting(at, other.and_then(|r| r.as_ref().err())),
            };
            let node = self.machine_of(who).map(|m| m.node.clone()).unwrap_or_default();
            return match at {
                At::Hardware(_) => {
                    let wish = s.wish.clone().unwrap_or_else(|| Wish::of(&look.hardware));
                    let can = self.demo || self.affinity.get(&who.0) == Some(&true);
                    let used = self.machine_of(who).and_then(|m| m.used).map(|u| u.1);
                    pages::hardware(look, &node, who.1, &wish, used, self.drive_of(who).as_ref(), can, busy(who))
                }
                At::Disk(_, slot) => pages::disk(look, slot, s.to, self.server_of(who).is_some(), busy(who)),
                At::Number(_) => pages::number(look, who.1, &s.typed, s.free, busy(who)),
                At::Host(_) => pages::move_to(look, &node, s.to, busy(who)),
                _ => {
                    let can_plan = self.demo || self.root.get(&who.0).is_some_and(|r| *r >= ssh::Root::Nightly);
                    let all = pages::Kept { look, naming: s.naming.as_deref(), storage: s.storage, can_plan, running: self.running_line(who), busy: busy(who) };
                    let page = if matches!(at, At::Snapshots(_)) { pages::snapshots(&all) } else { pages::backups(&all) };
                    // (from a list, nothing else says which machine it is)
                    if self.opened_machine().is_none() { Sheet { title: format!("{} of {}", page.title, self.name_of(who)), ..page } } else { page }
                }
            };
        }
        match at {
            At::App(target, kind, id) => {
                let none = vec![];
                let all = self.apps_of(target).unwrap_or(&none);
                let Some(app) = all.iter().find(|a| a.kind == *kind && a.id == *id) else {
                    return Sheet { title: crawlspace::core::apps::name(id, *kind).into(), lines: vec![Line::row("gone", ic::INFO, "It Is Not on the Server Any More", "")], ..Default::default() };
                };
                let report = self.care.get(target).and_then(|c| c.report());
                let text = |t: &str| t.replace(r"\040", " ");
                let shares: Vec<(String, String, bool)> = report.map(|r| r.mounts.iter().map(|m| (text(&m.target), text(&m.source), m.state == MountState::Mounted)).collect()).unwrap_or_default();
                let group: Vec<&One_> = all.iter().filter(|a| !app.group.is_empty() && a.group == app.group && a.id != app.id).collect();
                let care = self.care.get(target);
                let busy = care.and_then(|c| c.step());
                let host = target.split('@').nth(1).unwrap_or_default();
                let server = self.servers().into_iter().find(|s| s.target == *target).map_or(host.to_string(), |s| s.name);
                let mut page = pages::app(&pages::OneApp { app, details: s.details.as_ref(), host, server: &server, shares: &shares, group: &group, follow: s.follow, copied: s.copied, busy: busy.as_deref() });
                // (on this page a problem of the last job is about the app)
                if let (true, Some(c)) = (busy.is_none(), care) {
                    page.note = c.problem().into();
                }
                page
            }
            At::Nas(address) => {
                let Some(one) = self.nas.list.get(address) else { return Sheet { title: short(address), ..Default::default() } };
                let none = BTreeMap::new();
                let busy: Vec<String> = s.pressed.iter().filter(|p| p.0 == *address).map(|p| p.1.clone()).collect();
                match &one.reading {
                    Some(r) => {
                        let quiet: Vec<_> = self.dismissed_items().into_iter().filter(|(i, _)| i.place == Spot::Nas(address.clone())).collect();
                        let mut page = pages::nas(address, r, s.temps.get(address).unwrap_or(&none), pages::limit(&self.settings.warn), r.on.iter().any(|s| s == "ssh"), &busy, &quiet);
                        if one.is_reading() {
                            page.note = "Asking the TrueNAS…".into();
                        } else if !one.answers() {
                            page.note = one.problem().into();
                        }
                        page
                    }
                    None => Sheet { title: short(address), lines: vec![Line::row("reading", ic::CLOCK, if one.is_reading() { "Asking the TrueNAS…" } else { "It Does Not Answer" }, one.problem().trim_end_matches('.')).bad(!one.is_reading())], ..Default::default() },
                }
            }
            At::Older(nas, id) | At::Group(nas, id, _) => {
                let all = s.versions.get(&(nas.clone(), id.clone()));
                let Some((r, d)) = self.dataset(nas, id) else { return Sheet { title: "Older Versions".into(), ..Default::default() } };
                let busy = s.pressed.iter().any(|p| p.0 == *nas && p.1.starts_with("version "));
                let can_open = r.smb_of(d).is_some();
                match at {
                    At::Group(_, _, made) => pages::versions(*made, all.map(Vec::as_slice).unwrap_or_default(), self.settings.version_days(), can_open, busy),
                    _ => {
                        let nights = pages::Nights {
                            days: r.nights.iter().find(|n| n.0 == *id).map(|n| n.1),
                            backup: self.copy_of(nas, id).and_then(|(on, c)| Some((short(on), c.task.as_ref()?.days))),
                            busy: s.pressed.contains(&(nas.clone(), format!("night {id}"))),
                        };
                        let older = pages::older(d.used, d.older, all.map(Vec::as_slice), can_open, self.settings.version_days(), busy, &nights);
                        // (opened from the list, nothing else says of which dataset)
                        if self.nas.is_open() { older } else { Sheet { title: format!("Older Versions of {}", d.name()), ..older } }
                    }
                }
            }
            At::Weekly => {
                let all: Vec<(String, String, bool)> = self.servers().into_iter().map(|s| (s.target, s.name, s.id != OWN)).collect();
                let next = if self.sheets.weekly.is_empty() { self.settings.weekly.next(&chrono::Local::now()) } else { "It is at work now".into() };
                pages::weekly(&self.settings.weekly, &all, !self.settings.no_snapshots, &next)
            }
            At::History => pages::history(&s.history),
            At::Dismissed => pages::dismissed(&self.dismissed_items()),
            At::AddBackup => self.add_page(),
            At::Node(conn, node) => {
                let none = Node::default();
                let n = s.nodes.get(&(conn.clone(), node.clone())).unwrap_or(&none);
                pages::node(&pages::NodeUpdates { name: node, packages: n.packages.clone(), restart: n.restart, log: &n.log, busy: n.busy.then_some("Installing the updates. Leave Crawlspace open until it is done…") })
            }
            At::Place(conn, node) => {
                let found = self.hosts.iter().find(|h| h.id == *conn).and_then(|h| Some((h, h.reading.nodes.iter().find(|n| n.name == *node)?)));
                let Some((host, node)) = found else { return Sheet { title: node.clone(), lines: vec![Line::row("gone", ic::INFO, "It Does Not Answer Now", "")], ..Default::default() } };
                pages::host(&pages::OneHost { host, node, can_ssh: host.ssh_name(&node.name).is_some(), limit: pages::limit(&self.settings.warn) })
            }
            _ => Sheet::default(),
        }
    }

    fn overview(&self) -> Sheet {
        let Some(w) = &self.main else { return Sheet::default() };
        let g = w.global::<Servers>();
        let items = self.told_items();
        // (the ones on a server where something is done now)
        let busy: Vec<String> = items
            .iter()
            .filter(|i| {
                let target = match &i.place {
                    Spot::Machine(key) | Spot::App(key, ..) => self.target_at(key),
                    _ => None,
                };
                target.is_some_and(|t| self.care.get(&t).is_some_and(|c| c.is_busy()))
            })
            .map(|i| i.key.clone())
            .chain((!self.sheets.renewing.is_empty()).then(|| "certificates".to_string()))
            .collect();
        // (Crawlspace can't see whether a Windows would ask for its recovery key afterwards, so
        // that one is renewed on its own page, which says so)
        let old = |windows: bool| self.sheets.old.iter().filter(move |(_, win)| **win == windows).filter_map(|(who, _)| Some((format!("{}/{}", self.whole(&who.0), who.1), self.machine_of(who)?.name.clone()))).collect::<Vec<_>>();
        let hosts: Vec<Host> = machines::shown(&self.hosts).cloned().collect();
        let nas: Vec<(String, String, Vec<Space>, String)> = self.nas.spaces().map(|(a, s, why)| (a.clone(), short(a), s.to_vec(), why.to_string())).collect();
        pages::overview(&pages::Overview {
            running: self.backup_runs(),
            items: &items,
            dismissed: &self.dismissed_items(),
            busy: &busy,
            certificates: &old(false),
            windows: &old(true),
            updates: (g.get_summary().into(), g.get_about_summary().into(), g.get_can_update_all()),
            old_shares: (g.get_old_title().into(), g.get_old_about().into()),
            weekly: &self.settings.weekly,
            hosts: &hosts,
            nas: &nas,
            history: &self.sheets.history,
            limit: pages::limit(&self.settings.warn),
        })
    }

    /// user@host of a machine, by "whole/number".
    fn target_at(&self, key: &str) -> Option<String> {
        if let Some(i) = key.strip_prefix("own/") {
            return self.target(OWN, i.parse().ok()?);
        }
        let who = self.by_place(key)?;
        self.target(&who.0, who.1)
    }

    // ------------------------------------------------------------ clicks

    pub fn on_sheet_click(&mut self, c: Click) {
        let at = self.sheets.stack.last().cloned();
        let Some(c) = self.backups_click(at.as_ref(), c) else { return };
        match c {
            Click::Back => self.back(),
            Click::Close(number) => {
                if number == self.sheets.number {
                    self.close_sheets();
                }
            }
            Click::CloseNotice => {
                self.sheets.message.clear();
                self.show_sheets();
            }
            Click::Searched => self.show_lists(),
            Click::Warning(key) => {
                let page = match self.items().iter().find(|i| i.key == key).map(|i| &i.place) { Some(Spot::Nas(_)) => 7, Some(Spot::Copy(_)) => 12, _ => 10 };
                self.open_main(page);
                if !self.main.as_ref().is_some_and(|w| w.global::<Nav>().get_asking()) {
                    self.close_sheets();
                    self.open_item(&key);
                }
            }
            Click::App(id, vmid, container, app, web) => {
                let kind = if container { AppKind::Container } else { AppKind::Service };
                let Some(target) = self.target(&id, vmid) else { return };
                if web { self.open_web(&target, kind, &app) } else { self.open_sheet(At::App(target, kind, app)) }
            }
            Click::Delete(now) => self.delete_dataset(now),
            Click::SaveFile => self.save_file(),
            Click::LoadFile => self.load_file(),
            Click::Tool => match at {
                Some(At::Nas(a)) => {
                    self.read_nas();
                    self.read_temperatures(&a);
                    self.show_sheets();
                }
                _ => {
                    self.read_nas();
                    self.look_certificates(true);
                    self.on_pick(care::Pick::Check);
                }
            },
            Click::Open(key) => self.sheet_opened(at, key),
            Click::Act(key, word) => self.sheet_act(at, key, word),
            Click::Pick(key, i) => self.sheet_picked(at, key, i),
            Click::Switch(key, on) => self.sheet_switched(at, key, on),
            Click::Type(key, text) => self.sheet_typed(at, key, text),
            Click::Save(main) => self.sheet_save(at, main),
        }
    }

    /// Where a warning can be solved.
    fn open_item(&mut self, key: &str) {
        let Some(i) = self.items().into_iter().find(|i| i.key == key) else { return };
        match i.place {
            Spot::Nowhere => {}
            Spot::Nas(a) => self.open_sheet(At::Nas(a)),
            Spot::Machine(key) => self.show_machine(key),
            Spot::Copy(key) => {
                self.open_main(12);
                self.on_copy_click(copies::Click::Open(key));
            }
            Spot::App(key, container, id) => {
                if let Some(target) = self.target_at(&key) {
                    self.open_sheet(At::App(target, if container { AppKind::Container } else { AppKind::Service }, id));
                }
            }
            Spot::Connections => self.open_main(2),
        }
    }

    fn sheet_opened(&mut self, at: Option<At>, key: String) {
        let (what, rest) = key.split_once(' ').unwrap_or((&key, ""));
        let who = match &at {
            Some(At::Hardware(who)) => Some(who.clone()),
            _ => self.opened_machine(),
        };
        match (what, at, who) {
            ("page", ..) => {
                if let (Ok(page), Some(w)) = (rest.parse(), &self.main) {
                    w.invoke_visit(page);
                }
            }
            ("item", at, _) => {
                // (the page of a machine, a copy or a connection is one of the menu)
                if at.is_some() && self.items().iter().any(|i| i.key == rest && !matches!(i.place, Spot::Nas(_) | Spot::App(..))) {
                    self.close_sheets();
                }
                self.open_item(rest);
            }
            ("dismissed", None, _) => self.open_sheet(At::Dismissed),
            ("old", ..) => self.open_old(),
            ("weekly", ..) | ("updates", None, _) => self.open_sheet(At::Weekly),
            ("nas", None | Some(At::Nas(_)), _) => self.open_sheet(At::Nas(rest.into())),
            ("node", ..) => {
                if let Some((conn, node)) = rest.split_once('/') {
                    self.open_sheet(At::Node(conn.into(), node.into()));
                }
            }
            ("certificate", ..) => {
                if let Some(who) = self.by_place(rest) {
                    self.open_sheet(At::Hardware(who));
                }
            }
            ("older", None, _) => {
                if let Some((nas, id)) = self.nas.opened_dataset() {
                    self.open_sheet(At::Older(nas, id));
                }
            }
            ("group", Some(At::Older(nas, id)), _) => self.open_sheet(At::Group(nas, id, match rest { "Nightly" => Made::Nightly, "Night" => Made::Night, _ => Made::Schedule })),
            ("hardware", None, Some(who)) => self.open_sheet(At::Hardware(who)),
            ("snapshots", None, Some(who)) => self.open_sheet(At::Snapshots(who)),
            ("backups", None, Some(who)) => self.open_sheet(At::Kept(who)),
            ("disk", Some(At::Hardware(_)), Some(who)) => self.open_sheet(At::Disk(who, rest.into())),
            ("host", Some(At::Hardware(_)), Some(who)) => self.open_sheet(At::Host(who)),
            ("host", ..) => {
                if let Some((conn, node)) = rest.split_once('/') {
                    self.open_sheet(At::Place(conn.into(), node.into()));
                }
            }
            ("machine", Some(At::Place(..)), _) => self.show_machine(rest.into()),
            ("number", Some(At::Hardware(_)), Some(who)) => self.open_sheet(At::Number(who)),
            ("app", Some(At::App(target, ..)), _) => {
                if let Some((kind, id)) = rest.split_once(' ') {
                    self.open_sheet(At::App(target, if kind == "1" { AppKind::Container } else { AppKind::Service }, id.into()));
                }
            }
            ("share", Some(At::App(target, ..)), _) => {
                if let Some(s) = self.servers().into_iter().find(|s| s.target == target) {
                    let key = format!("{}/{}", self.whole(&s.id), s.vmid);
                    self.show_machine(key);
                }
            }
            _ => {}
        }
    }

    fn sheet_act(&mut self, at: Option<At>, key: String, word: String) {
        let (what, rest) = key.split_once(' ').unwrap_or((&key, ""));
        let rest = rest.to_string();
        match (what, at) {
            ("set", None) => self.open_main(2),
            ("updates", None) => self.on_server_click(care::ServerClick::UpdateAll),
            ("certificates", None) => {
                self.sheets.renewing = self.sheets.old.iter().filter(|(_, windows)| !**windows).map(|(who, _)| who.clone()).collect();
                self.renew_next();
            }
            ("head", None) => self.open_sheet(At::History),
            ("item", _) if word == "Dismiss" => self.dismiss(&rest),
            ("item", _) if word == "Show Again" => self.show_again(&rest),
            ("item", None) => self.solve(&rest),
            ("certificates", Some(At::Hardware(who))) => self.start_task(&who, Task::Certificates),
            ("head", Some(At::Snapshots(_))) => {
                self.sheets.naming = Some(String::new());
                self.show_sheets();
            }
            ("head", Some(At::Kept(who))) => {
                let to = self.backup_store(&who);
                if let Some(to) = to {
                    self.start_task(&who, Task::BackUp(to));
                }
            }
            ("take", Some(At::Snapshots(who))) => {
                let name = self.sheets.naming.take().filter(|_| word == "Take").and_then(|n| snapshot_name(&n));
                match name {
                    Some(n) => self.start_task(&who, Task::Take(n)),
                    None => self.show_sheets(),
                }
            }
            ("snapshot", Some(At::Snapshots(who))) => self.start_task(&who, if word == "Delete" { Task::Drop(rest) } else { Task::GoBack(rest) }),
            ("backup", Some(At::Kept(who))) => self.start_task(&who, Task::Restore(rest)),
            (_, Some(At::App(target, kind, id))) => self.app_act(&target, kind, &id, what, &word),
            (_, Some(At::Nas(address))) => self.nas_act(&address, &key, &word),
            ("version", Some(At::Older(nas, id) | At::Group(nas, id, _))) => {
                if word == "Open" {
                    self.open_version(&nas, &id, &rest);
                } else {
                    self.drop_version(nas, id, rest);
                }
            }
            ("head", Some(At::Place(conn, node))) => {
                let label = self.hosts.iter().find(|h| h.id == conn).map(|h| pages::host_name(h, &node)).unwrap_or_default();
                self.open_new(conn, label);
            }
            ("proxmox", Some(At::Place(conn, node))) => {
                if word == "Open SSH" {
                    if let Some(name) = self.hosts.iter().find(|h| h.id == conn).and_then(|h| h.ssh_name(&node)) {
                        self.open_host(&name);
                    }
                } else if !self.demo {
                    self.open_host_page(&conn, &node);
                }
            }
            ("updates", Some(At::Node(conn, node))) => self.upgrade_node(&conn, &node),
            _ => {}
        }
    }

    fn sheet_picked(&mut self, at: Option<At>, key: String, i: usize) {
        match (at, key.as_str()) {
            (Some(At::Hardware(who)), _) => {
                let Some(Ok(l)) = self.sheets.looks.get(&who) else { return };
                let h = &l.hardware;
                let w = self.sheets.wish.get_or_insert_with(|| Wish::of(h));
                match key.as_str() {
                    "cpus" => w.cpus = pages::cpu_choices(h.cpus, l.host_cpus).get(i).copied().unwrap_or(h.cpus),
                    "memory" => w.memory = pages::memory_choices(h.memory, l.host_memory).get(i).copied().unwrap_or(h.memory),
                    _ => {}
                }
            }
            (Some(At::Disk(..)), "size") => self.sheets.to.0 = i,
            (Some(At::Disk(..)), _) => self.sheets.to.1 = i,
            (Some(At::Host(_)), "to") => self.sheets.to = (i, 0),
            (Some(At::Host(_)), _) => self.sheets.to.1 = i,
            (Some(At::Kept(who)), "storage") => {
                self.sheets.storage = i;
                // (the nightly one goes there, too)
                let on = matches!(self.sheets.looks.get(&who), Some(Ok(l)) if l.nightly.is_some());
                if let Some(to) = self.backup_store(&who).filter(|_| on) {
                    return self.start_task(&who, Task::Nightly(Some(to)));
                }
            }
            (Some(At::Older(..)), "keep") => {
                self.settings.keep_versions = KEEP.get(i).copied();
                self.save();
                self.tidy_versions();
            }
            (Some(At::Older(nas, id)), "nights") => {
                let now = self.dataset(&nas, &id).and_then(|(r, _)| r.nights.iter().find(|n| n.0 == id)).map(|n| n.1);
                // (as the page lists them)
                let mut all: Vec<u32> = STAYS.iter().copied().chain(now).collect();
                all.sort_unstable();
                all.dedup();
                return self.keep_nightly(nas, id, all.get(i).copied());
            }
            (Some(At::Weekly), _) => {
                let w = &mut self.settings.weekly;
                match key.split_once(' ') {
                    Some(("server", target)) => {
                        w.by_hand.retain(|t| t != target);
                        if i == 1 {
                            w.by_hand.push(target.into());
                        }
                    }
                    _ if key == "day" => w.day = i as u32,
                    _ => w.hour = i as u32,
                }
                self.weekly_changed();
            }
            _ => {}
        }
        self.show_sheets();
    }

    fn sheet_switched(&mut self, at: Option<At>, key: String, on: bool) {
        match at {
            Some(At::Hardware(who)) => {
                if let Some(Ok(l)) = self.sheets.looks.get(&who) {
                    self.sheets.wish.get_or_insert_with(|| Wish::of(&l.hardware)).onboot = on;
                }
            }
            Some(At::Kept(who)) => {
                let to = self.backup_store(&who).filter(|_| on);
                return self.start_task(&who, Task::Nightly(to));
            }
            Some(At::Older(nas, id)) => return self.keep_nightly(nas, id, on.then_some(STAYS_FIRST)),
            Some(At::App(target, kind, id)) => return self.app_job(&target, Job::AppBoot(kind, id, on)),
            Some(At::Weekly) => {
                match key.as_str() {
                    "on" => self.settings.weekly.on = on,
                    _ => self.settings.weekly.restart = on,
                }
                self.weekly_changed();
            }
            _ => {}
        }
        self.show_sheets();
    }

    /// Another time counts from now on: not for one that has just passed.
    fn weekly_changed(&mut self) {
        self.settings.weekly.last = chrono::Utc::now().timestamp();
        self.save();
    }

    fn sheet_typed(&mut self, at: Option<At>, key: String, text: String) {
        match at {
            Some(At::Hardware(who)) if key == "affinity" => {
                if let Some(Ok(l)) = self.sheets.looks.get(&who) {
                    self.sheets.wish.get_or_insert_with(|| Wish::of(&l.hardware)).affinity = text.trim().into();
                }
            }
            Some(At::Number(who)) => {
                self.sheets.typed = text.trim().into();
                self.sheets.free = None;
                let typed = self.sheets.typed.clone();
                if let Some(n) = create::valid_number(&typed).filter(|n| *n != who.1) {
                    if self.demo {
                        let used = self.hosts.iter().any(|h| h.reading.machines.iter().any(|m| m.vmid == n));
                        self.sheets.free = Some(!used);
                    } else if let Some(run) = self.runs.get(&who.0) {
                        let client = run.client.clone();
                        self.rt.spawn(async move {
                            if let Ok(free) = client.is_free(n).await {
                                done(Done::Free(typed, free));
                            }
                        });
                    }
                }
            }
            Some(At::Snapshots(_)) => self.sheets.naming = Some(text),
            _ => {}
        }
        self.show_sheets();
    }

    fn sheet_save(&mut self, at: Option<At>, main: bool) {
        let Some(at) = at else { return };
        let (At::Hardware(who) | At::Disk(who, _) | At::Number(who) | At::Host(who)) = &at else { return };
        let Some(Ok(l)) = self.sheets.looks.get(who) else { return };
        let task = match &at {
            At::Hardware(_) => {
                let Some(mut w) = self.sheets.wish.clone() else { return };
                let Some(cpus) = affinity(&w.affinity, if l.host_cpus == 0 { 1024 } else { l.host_cpus }) else {
                    return self.say_sheet(&format!("Runs on Processors: type processors from 0 to {}, such as 0-5,8.", l.host_cpus.max(1) - 1), true);
                };
                if w.affinity != l.hardware.affinity {
                    w.affinity = create::ranges(&cpus);
                }
                let restarts = l.running && (w.cpus != l.hardware.cpus || w.memory != l.hardware.memory || w.affinity != l.hardware.affinity);
                Task::Save(w, main && restarts)
            }
            At::Disk(_, slot) => {
                let Some(d) = l.hardware.disks.iter().find(|d| d.slot == *slot) else { return };
                let size = (self.sheets.to.0 > 0).then(|| pages::size_choices(d.size).get(self.sheets.to.0).copied()).flatten();
                let to = (self.sheets.to.1 > 0).then(|| l.stores.iter().filter(|s| s.name != d.storage).nth(self.sheets.to.1 - 1).map(|s| s.name.clone())).flatten();
                Task::Disk(slot.clone(), size, to)
            }
            At::Number(_) => match create::valid_number(&self.sheets.typed) {
                Some(n) if self.sheets.free == Some(true) => Task::Number(n),
                _ => return,
            },
            _ => match pages::move_storage(l, self.sheets.to) {
                Some((to, storage)) => Task::Move(to, storage),
                None => return,
            },
        };
        let who = who.clone();
        self.start_task(&who, task);
    }

    // ------------------------------------------------------------ machines

    /// The storage that is picked for the backups of a machine.
    fn backup_store(&self, who: &Who) -> Option<String> {
        let Some(Ok(l)) = self.sheets.looks.get(who) else { return None };
        l.backup_stores.get(self.sheets.storage).or(l.backup_stores.first()).cloned()
    }

    /// Reads what the pages of a machine show.
    pub fn look_at(&mut self, who: &Who) {
        if who.0 == OWN || self.machine_of(who).is_none_or(|m| m.container) {
            return;
        }
        if self.demo {
            let m = self.machine_of(who).cloned().unwrap_or_default();
            let other = if m.node == "pve" { "pve2" } else { "pve" };
            self.sheets.looks.entry(who.clone()).or_insert_with(|| Ok(hardware::demo(&m, other)));
            return;
        }
        let Some(g) = self.ground(who) else { return };
        if !self.sheets.asking.insert(who.clone()) {
            return;
        }
        let others: Vec<String> = self.hosts.iter().filter(|h| h.id == who.0).flat_map(|h| h.reading.nodes.iter().filter(|n| n.online).map(|n| n.name.clone())).collect();
        let who = who.clone();
        self.rt.spawn(async move { done(Done::Look(who, Box::new(g.look(&others).await))) });
    }

    /// Which machines still have the old certificates for Secure Boot. Few times a day is enough.
    pub fn look_certificates(&mut self, now: bool) {
        let fresh = self.sheets.certificates_at.is_some_and(|t| t.elapsed() < Duration::from_secs(6 * 3600));
        if fresh && !now {
            return;
        }
        if self.demo {
            self.sheets.certificates_at = Some(Instant::now());
            for h in &self.hosts {
                for m in h.reading.machines.iter().filter(|m| ["files", "desk"].contains(&m.name.as_str())) {
                    self.sheets.old.insert((h.id.clone(), m.vmid), m.name == "desk");
                }
            }
            return;
        }
        let all: Vec<(Who, Ground)> = machines::shown(&self.hosts).filter(|h| h.link == Link::Connected).flat_map(|h| h.reading.machines.iter().filter(|m| !m.container).map(|m| (h.id.clone(), m.vmid))).filter_map(|who| self.ground(&who).map(|g| (who, g))).collect();
        if all.is_empty() {
            return;
        }
        self.sheets.certificates_at = Some(Instant::now());
        self.rt.spawn(async move {
            let mut old = vec![];
            for (who, g) in all {
                if let Some((true, windows)) = g.old_certificates().await {
                    old.push((who, windows));
                }
            }
            done(Done::Certificates(old));
        });
    }

    fn renew_next(&mut self) {
        if let Some(who) = self.sheets.renewing.first().cloned() {
            self.start_task(&who, Task::Certificates);
            if !self.sheets.working.contains_key(&who) {
                // (something else is done with it, or it is gone)
                self.sheets.renewing.remove(0);
                self.renew_next();
            }
        }
        self.show_sheets();
    }

    /// Something is done with the machine now, so it can't be turned on or off.
    pub fn is_worked_on(&self, id: &str, vmid: u32) -> bool {
        self.sheets.working.contains_key(&(id.to_string(), vmid))
    }

    pub(super) fn start_task(&mut self, who: &Who, t: Task) {
        if self.sheets.working.contains_key(who) || self.machine_of(who).is_none() || self.server_of(who).is_some_and(|s| self.care.get(&s.target).is_some_and(|c| c.is_busy())) {
            return self.say_sheet("Something else is done with this machine now. Try again when that has ended.", true);
        }
        self.sheets.message.clear();
        self.sheets.working.insert(who.clone(), t.busy().into());
        let who = who.clone();
        if self.demo {
            slint::Timer::single_shot(Duration::from_millis(1500), move || done(Done::Worked(who.clone(), t.clone(), Ok(String::new()))));
        } else if let (Some(g), Some(run)) = (self.ground(&who), self.runs.get(&who.0)) {
            let address = run.client.address();
            self.rt.spawn(async move {
                let told = who.clone();
                let say = move |s: &str| done(Done::Step(told.clone(), s.into()));
                let r = work(&g, &t, address, &say).await;
                done(Done::Worked(who, t, r));
            });
        } else {
            self.sheets.working.remove(&who);
        }
        self.show_sheets();
    }

    fn task_done(&mut self, who: Who, t: Task, r: Result<String, String>) {
        let name = self.name_of(&who);
        self.sheets.working.remove(&who);
        if let Task::BackUp(_) = t {
            self.look_at_backups();
            // (what the user stopped is no failure, and the stop says by itself how it went)
            if self.was_stopped(&who) && r.is_err() {
                self.look_at(&who);
                return self.show_state();
            }
        }
        let (about, title) = t.did(&name);
        self.record(about, title, match &r { Ok(note) => note.clone(), Err(why) => why.clone() }, r.is_err());
        if let Some(run) = self.runs.get(&who.0) {
            run.wake.notify_one();
        }
        let here = |s: &State, at: &At| s.stack.last() == Some(at);
        match &r {
            Err(why) => {
                log::warn!("{name}: {why}");
                self.say_sheet(why, true);
            }
            Ok(note) => {
                if self.demo {
                    if let Some(Ok(l)) = self.sheets.looks.get_mut(&who) {
                        made_up(l, &t);
                    }
                }
                let mut text = note.clone();
                match &t {
                    Task::Save(..) if here(&self.sheets, &At::Hardware(who.clone())) => {
                        self.sheets.wish = None;
                        text = "Saved.".into();
                    }
                    Task::Certificates => {
                        self.sheets.old.remove(&who);
                        text = format!("{name} has the new certificates.");
                    }
                    Task::Disk(slot, size, _) => {
                        if here(&self.sheets, &At::Disk(who.clone(), slot.clone())) {
                            self.back();
                        }
                        // (Ubuntu uses the new room right away)
                        match (size, self.server_of(&who)) {
                            (Some(_), Some(s)) => {
                                self.start_job(&s.id, s.vmid, Job::GrowDisk(slot.clone()));
                                text = "The disk is larger, and Ubuntu is taking the new room now.".into();
                            }
                            (Some(_), None) => text = "The disk is larger. Make the partition larger in the machine, too.".into(),
                            _ => text = "The disk is at its new place.".into(),
                        }
                    }
                    Task::Number(n) => return self.renumbered(who, *n, note),
                    Task::Move(to, _) => {
                        if self.demo {
                            if let Some(m) = self.host(&who.0).and_then(|h| h.reading.machines.iter_mut().find(|m| m.vmid == who.1)) {
                                m.node = to.clone();
                            }
                        }
                        text = format!("{name} is on {to} now.");
                        if here(&self.sheets, &At::Host(who.clone())) {
                            self.sheets.looks.remove(&who);
                            self.back();
                        }
                    }
                    Task::GoBack(_) => text = format!("{name} is as it was then."),
                    Task::Restore(_) => text = format!("{name} is restored."),
                    Task::BackUp(_) => text = format!("{name} is backed up."),
                    _ => {}
                }
                self.say_sheet(&text, false);
            }
        }
        self.look_at(&who);
        if matches!(t, Task::Certificates) && self.sheets.renewing.first() == Some(&who) {
            if r.is_err() {
                // (the next one may fail for the same reason, and would be off for nothing)
                self.sheets.renewing.clear();
                self.notice(&format!("The certificates of {name} were not renewed. {}", r.err().unwrap_or_default()), true);
            } else {
                self.sheets.renewing.remove(0);
                self.renew_next();
            }
        }
        self.show_state();
    }

    /// Everything that is known by the number goes along with it.
    fn renumbered(&mut self, who: Who, n: u32, note: &str) {
        let (was, now) = (self.hosts.iter().find(|h| h.id == who.0).map(|h| (h.key(who.1), h.key(n)))).unwrap_or_default();
        if let Some(name) = self.settings.addresses.remove(&was) {
            self.settings.addresses.insert(now, name);
        }
        self.save();
        let name = self.name_of(&who);
        if let Some(h) = self.host(&who.0) {
            h.reading.machines.iter_mut().filter(|m| m.vmid == who.1).for_each(|m| m.vmid = n);
        }
        let look = self.sheets.looks.remove(&who);
        let new: Who = (who.0.clone(), n);
        self.sheets.looks.extend(look.map(|l| (new.clone(), l)));
        if let Some(windows) = self.sheets.old.remove(&who) {
            self.sheets.old.insert(new.clone(), windows);
        }
        let (old_key, key) = (format!("{}/{}", self.whole(&who.0), who.1), format!("{}/{n}", self.whole(&who.0)));
        if let Some(w) = self.main.as_ref().filter(|w| w.get_opened() == old_key.as_str()) {
            w.set_opened(key.into());
        }
        // (the page goes back to the hardware of the machine, under its new number)
        let open = self.sheets.stack.iter().any(|a| matches!(a, At::Number(o) if *o == who));
        if open {
            self.sheets.stack = vec![At::Hardware(new.clone())];
            self.entered();
        }
        self.put_typed();
        let more = if note.is_empty() { String::new() } else { format!(" {}.", note.trim_end_matches('.')) };
        self.say_sheet(&format!("{name} has the number {n} now.{more}"), false);
        self.look_at(&new);
        self.show_state();
    }

    /// The button of a warning.
    fn solve(&mut self, key: &str) {
        let Some(i) = self.items().into_iter().find(|i| i.key == key) else { return };
        match (i.action, &i.place) {
            ("Mount", Spot::Machine(place)) => {
                let Some(target) = self.target_at(place) else { return };
                let at = self.watch.mounts(&target).into_iter().find(|m| key.ends_with(&format!(" {}", m.target.replace(r"\040", " ")))).map(|m| m.target);
                if let Some(at) = at {
                    self.job_on(&target, Job::Mount(at));
                }
            }
            ("Make Larger", Spot::Machine(place)) => {
                if let Some(who) = self.by_place(place) {
                    self.sheets.stack = vec![];
                    self.look_at(&who);
                    self.open_sheet(At::Hardware(who));
                }
            }
            (word, Spot::App(place, container, id)) => {
                if let (Some(target), Some(power)) = (self.target_at(place), Power::of(word)) {
                    self.app_job(&target, Job::App(if *container { AppKind::Container } else { AppKind::Service }, id.clone(), power));
                }
            }
            _ => {}
        }
        self.show_sheets();
    }

    fn job_on(&mut self, target: &str, job: Job) {
        if let Some(s) = self.servers().into_iter().find(|s| s.target == target) {
            self.start_job(&s.id, s.vmid, job);
        }
    }

    // ------------------------------------------------------------ one app

    fn app_job(&mut self, target: &str, job: Job) {
        self.sheets.message.clear();
        self.job_on(target, job);
        self.show_sheets();
    }

    fn open_web(&self, target: &str, kind: AppKind, id: &str) {
        let host = target.split('@').nth(1).unwrap_or_default();
        let url = self.apps_of(target).and_then(|all| pages::web(host, all.iter().find(|a| a.kind == kind && a.id == id)?));
        if let Some(url) = url.filter(|_| !self.demo) {
            sys::open_url(&url);
        }
    }

    fn app_act(&mut self, target: &str, kind: AppKind, id: &str, what: &str, word: &str) {
        match (what, word) {
            ("power", _) => {
                if let Some(p) = Power::of(word) {
                    self.app_job(target, Job::App(kind, id.into(), p));
                }
            }
            ("web", _) => self.open_web(target, kind, id),
            ("server", "Open SSH") => {
                if let Some(s) = self.servers().into_iter().find(|s| s.target == target) {
                    self.open_ssh(&s.id, s.vmid);
                }
            }
            ("image", _) => self.app_job(target, Job::AppUpdate(id.into())),
            ("head", "Copy") => {
                let text = self.sheets.details.as_ref().map(|d| d.log.join("\r\n")).unwrap_or_default();
                match sys::copy_text(&text) {
                    Ok(()) => {
                        self.sheets.copied = true;
                        self.copied();
                    }
                    Err(e) => log::error!("clipboard: {e}"),
                }
                self.show_sheets();
            }
            ("head", "Follow" | "Stop Following") => {
                self.sheets.follow = word == "Follow";
                self.show_sheets();
            }
            _ => {}
        }
    }

    /// Reads what the page of an app says besides: everything, or only the log.
    fn read_app(&mut self, at: At, all: bool) {
        let At::App(target, kind, id) = &at else { return };
        if self.sheets.reading && !all {
            return;
        }
        if self.demo {
            let d = self.apps_of(target).and_then(|a| a.iter().find(|a| a.kind == *kind && a.id == *id)).map(crawlspace::core::apps::demo_details);
            // (what was updated here stays so)
            let updated = self.sheets.history.events.iter().any(|e| e.title.starts_with(&format!("Updated {id} on ")));
            self.sheets.details = d.map(|d| if updated { Details { newer: Some(false), made: chrono::Utc::now().timestamp(), ..d } } else { d });
            return self.show_sheets();
        }
        let Some(s) = self.servers().into_iter().find(|s| s.target == *target) else { return };
        let around = self.around(&s.id, s.vmid, target, &Job::Check);
        self.sheets.reading = true;
        let (kind, id) = (*kind, id.clone());
        self.rt.spawn(async move {
            let d = ubuntu::details(&around, kind, &id, all).await;
            done(Done::Details(at, all, d));
        });
    }

    /// A job ended on a server whose app may be open.
    pub fn app_done(&mut self, target: &str) {
        if let Some(at) = self.sheets.stack.last().filter(|a| matches!(a, At::App(t, ..) if t == target)).cloned() {
            self.read_app(at, true);
        }
    }

    // ------------------------------------------------------------ TrueNAS

    fn read_temperatures(&mut self, address: &str) {
        let Some(one) = self.nas.list.get(address) else { return };
        let drives: Vec<String> = one.reading.iter().flat_map(|r| r.health.drives.iter().map(|d| d.name.clone())).collect();
        if self.demo {
            self.sheets.temps.insert(address.into(), drives.into_iter().enumerate().map(|(i, d)| (d, 34 + i as i64)).collect());
            return;
        }
        if drives.is_empty() {
            return;
        }
        let (client, address) = (one.client.clone(), address.to_string());
        self.rt.spawn(async move {
            let v = client.temperatures(&drives).await;
            done(Done::Temperatures(address, drives.into_iter().filter_map(|d| crawlspace::core::health::temperature(&v, &d).map(|t| (d, t))).collect()));
        });
    }

    fn nas_act(&mut self, address: &str, key: &str, word: &str) {
        if word == "Open SSH" {
            return self.on_nas_click(nas::Click::Ssh(address.into()));
        }
        if key == "nas" {
            if !self.demo {
                sys::open_url(&format!("https://{address}/"));
            }
            return;
        }
        let Some(one) = self.nas.list.get(address) else { return };
        let pressed = (address.to_string(), key.to_string());
        if self.sheets.pressed.contains(&pressed) {
            return;
        }
        let Some((what, name)) = key.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())) else { return };
        if self.demo {
            let mut r = one.reading.clone().unwrap_or_default();
            let (gone, left) = std::mem::take(&mut r.health.alerts).into_iter().partition(|a| what == "alert" && a.id == name);
            r.health.alerts = left;
            r.health.dismissed.extend::<Vec<_>>(gone);
            let p = pressed.clone();
            slint::Timer::single_shot(Duration::from_millis(800), move || done(Done::Nas(p.0, p.1, Ok(Box::new(r)))));
        } else {
            let (client, p) = (one.client.clone(), pressed.clone());
            self.rt.spawn(async move {
                let r = if what == "alert" { client.dismiss(&name).await } else { client.scrub(&name).await };
                done(Done::Nas(p.0, p.1, r.map(Box::new)));
            });
        }
        self.sheets.pressed.push(pressed);
        self.show_sheets();
    }

    /// An older version each night, for so many days, or none any more.
    fn keep_nightly(&mut self, nas: String, id: String, days: Option<u32>) {
        let key = (nas.clone(), format!("night {id}"));
        let Some(one) = self.nas.list.get(&nas).filter(|_| !self.sheets.pressed.contains(&key)) else { return };
        let (client, now) = (one.client.clone(), one.reading.clone());
        self.sheets.pressed.push(key.clone());
        if self.demo {
            let mut r = now.unwrap_or_default();
            r.nights.retain(|n| n.0 != id);
            r.nights.extend(days.map(|d| (id, d)));
            slint::Timer::single_shot(Duration::from_millis(600), move || done(Done::Nas(key.0.clone(), key.1.clone(), Ok(Box::new(r.clone())))));
        } else {
            self.rt.spawn(async move {
                let r = client.nightly(&id, days).await;
                done(Done::Nas(key.0, key.1, r.map(Box::new)));
            });
        }
        self.show_sheets();
    }

    fn read_versions(&mut self, nas: &str, id: &str) {
        let key = (nas.to_string(), id.to_string());
        if self.demo {
            self.sheets.versions.entry(key).or_insert_with(|| crawlspace::core::health::demo_versions(id));
            return;
        }
        let Some(client) = self.nas.list.get(nas).map(|o| o.client.clone()) else { return };
        self.rt.spawn(async move {
            let r = client.versions(&key.1).await;
            done(Done::Versions(key.0, key.1, r));
        });
    }

    fn drop_version(&mut self, nas: String, id: String, version: String) {
        let pressed = (nas.clone(), format!("version {version}"));
        if self.sheets.pressed.iter().any(|p| p.0 == nas && p.1.starts_with("version ")) {
            return;
        }
        self.sheets.pressed.push(pressed);
        if self.demo {
            if let Some(all) = self.sheets.versions.get_mut(&(nas.clone(), id.clone())) {
                all.retain(|v| v.id != version);
            }
            slint::Timer::single_shot(Duration::from_millis(800), move || done(Done::Dropped(nas.clone(), id.clone(), 1, None)));
        } else if let Some(client) = self.nas.list.get(&nas).map(|o| o.client.clone()) {
            self.rt.spawn(async move {
                let (n, why) = client.drop_versions(&[version]).await;
                done(Done::Dropped(nas, id, n, why));
            });
        }
        self.show_sheets();
    }

    /// The folder as it was then, in File Explorer.
    fn open_version(&mut self, nas: &str, id: &str, version: &str) {
        let share = self.dataset(nas, id).and_then(|(r, d)| r.smb_of(d)).map(|s| s.name.clone());
        let v = self.sheets.versions.get(&(nas.to_string(), id.to_string())).and_then(|all| all.iter().find(|v| v.id == version));
        let (Some(share), Some(v), false) = (share, v, self.demo) else { return };
        let all = places(super::nas::host_of(nas), &share, v);
        self.rt.spawn_blocking(move || {
            let there = all.into_iter().find(|p| std::fs::read_dir(p).is_ok());
            done(Done::Opened(match there {
                Some(p) => {
                    sys::open_url(&p);
                    None
                }
                None => Some(format!(r"Windows could not open that version. Open \\{share} in File Explorer, right-click it, and pick Restore previous versions.", share = share)),
            }));
        });
    }

    /// Deletes what Crawlspace kept longer than the user wants.
    pub fn tidy_versions(&mut self) {
        self.sheets.tidy_at = Some(Instant::now() + Duration::from_secs(24 * 3600));
        let days = self.settings.version_days();
        for (address, client, _) in self.nas.quiet() {
            if self.demo {
                continue;
            }
            self.rt.spawn(async move {
                match client.tidy(days).await {
                    Ok(n) => done(Done::Tidied(address, n, false)),
                    Err(why) => log::warn!("{address}: old versions: {why}"),
                }
            });
        }
    }

    // ---- a dataset that goes

    /// Says what would go, or does it. `now`: the name was typed.
    fn delete_dataset(&mut self, now: bool) {
        let Some((nas, id)) = self.nas.opened_dataset() else { return };
        let Some((r, d)) = self.dataset(&nas, &id) else { return };
        let children = r.datasets.iter().filter(|o| o.id.starts_with(&format!("{id}/"))).count();
        let on: Vec<(String, String, String)> = self
            .servers()
            .into_iter()
            .filter_map(|s| {
                let report = self.care.get(&s.target)?.report()?;
                let at = self.mount_of(&report.mounts, &nas, &d.path)?.target.clone();
                Some((s.target, s.name, at))
            })
            .collect();
        let name = d.name().to_string();
        if !now {
            let mut text = format!("{} of files go, with all older versions of them. This can’t be undone.", machines::size(d.used));
            if !on.is_empty() {
                text += &format!(" {} {} it mounted: Crawlspace takes it off there first. Apps that use it lose it.", crawlspace::core::accounts::listed(&on.iter().map(|o| o.1.clone()).collect::<Vec<_>>()), if on.len() == 1 { "has" } else { "have" });
            }
            if r.smb_of(d).is_some() {
                text += " Its SMB share goes, too.";
            }
            if let Some((other, _)) = self.copy_of(&nas, &id) {
                text += &format!(" The copy on {} stays.", short(other));
            }
            let blocked = children > 0;
            if blocked {
                text = format!("There {} in it. Delete {} first.", if children == 1 { "is 1 dataset".into() } else { format!("are {children} datasets") }, if children == 1 { "that one" } else { "those" });
            }
            if let Some(w) = &self.main {
                let g = w.global::<Shares>();
                g.set_delete_text(if blocked { text } else { format!("{text} Type {name} to confirm.") }.into());
                g.set_delete_name(if blocked { "" } else { &name }.into());
            }
            return;
        }
        if children > 0 || self.nas.is_busy() || self.sheets.dropping.is_some() {
            return self.say_nas("Something else is done on that TrueNAS now. Try again in a moment.", true);
        }
        self.nas.close();
        self.show_edit();
        self.say_nas(&format!("Deleting {name}…"), false);
        self.sheets.dropping = Some(Dropping { nas, id, wait: on.iter().map(|o| o.0.clone()).collect(), problems: vec![] });
        if on.is_empty() {
            return self.drop_dataset();
        }
        for (target, _, at) in on {
            if self.care.get(&target).is_some_and(|c| c.is_busy()) {
                self.let_go(&target, &Err("It is busy. Try again in a moment.".into()));
            } else {
                self.job_on(&target, Job::Remove(at));
            }
        }
    }

    /// A job ended on a server that had the dataset.
    pub fn let_go(&mut self, target: &str, r: &Result<(), String>) {
        let name = self.servers().into_iter().find(|s| s.target == target).map_or(target.to_string(), |s| s.name);
        let Some(d) = self.sheets.dropping.as_mut().filter(|d| d.wait.iter().any(|t| t == target)) else { return };
        d.wait.retain(|t| t != target);
        d.problems.extend(r.as_ref().err().map(|why| format!("{name}: {why}")));
        if d.wait.is_empty() {
            self.drop_dataset();
        }
    }

    fn drop_dataset(&mut self) {
        let Some(d) = self.sheets.dropping.take() else { return };
        if !d.problems.is_empty() {
            return self.say_nas(&format!("Nothing was deleted, because a server did not let go of it. {}", d.problems.join(" ")), true);
        }
        if self.demo {
            let mut r = self.nas.list.get(&d.nas).and_then(|o| o.reading.clone()).unwrap_or_default();
            r.datasets.retain(|o| o.id != d.id);
            return slint::Timer::single_shot(Duration::from_millis(800), move || done(Done::Deleted(d.nas.clone(), d.id.clone(), Ok(()), Some(Box::new(r.clone())))));
        }
        let Some(client) = self.nas.list.get(&d.nas).map(|o| o.client.clone()) else { return };
        self.rt.spawn(async move {
            let (r, now) = client.delete_dataset(&d.id).await;
            done(Done::Deleted(d.nas, d.id, r, now.map(Box::new)));
        });
    }

    // ------------------------------------------------------------ the hosts

    /// Where SSH reaches a host of Proxmox: its name, or its address when DNS has no name.
    pub(super) fn node_address(&self, conn: &str, node: &str) -> Option<String> {
        let h = self.hosts.iter().find(|h| h.id == conn)?;
        h.ssh_name(node).or_else(|| h.reading.nodes.iter().find(|n| n.name == node)?.address.clone()).or_else(|| self.own.get(&format!("{conn}/{node}")).map(|a| a.to_string())).or_else(|| (h.reading.nodes.len() == 1).then(|| self.runs.get(conn).map(|r| r.client.address())).flatten())
    }

    /// The web page of a Proxmox host.
    fn open_host_page(&self, conn: &str, node: &str) {
        let Some(h) = self.hosts.iter().find(|h| h.id == conn) else { return };
        let used = || self.runs.get(conn).map_or(h.address.clone(), |r| r.client.address());
        let address = if h.reading.nodes.len() > 1 { self.node_address(conn, node).unwrap_or_else(used) } else { used() };
        sys::open_url(&format!("https://{address}{}", if address.contains(':') { "" } else { ":8006" }));
    }

    /// From the right-click menu of a machine in a list.
    pub fn quick(&mut self, id: String, vmid: u32, what: &str) {
        let who = (id, vmid);
        match what {
            "Update" => self.start_job(&who.0, vmid, Job::Update),
            "Snapshot" => {
                self.open_sheet(At::Snapshots(who));
                self.sheets.naming = Some(String::new());
                self.show_sheets();
            }
            "Backup" => {
                self.open_sheet(At::Kept(who.clone()));
                self.back_up_machine(&format!("{}/{vmid}", who.0));
            }
            _ => {}
        }
    }

    fn ask_node(&mut self, conn: &str, node: &str) {
        let key = (conn.to_string(), node.to_string());
        let n = self.sheets.nodes.entry(key.clone()).or_default();
        if n.busy {
            return;
        }
        n.packages = None;
        if self.demo {
            n.packages = Some(Ok(if n.log.is_empty() { vec!["pve-manager 9.1.4".into(), "proxmox-kernel-6.17 6.17.4-2".into(), "libpve-common-perl 9.1.1".into()] } else { vec![] }));
            return;
        }
        let Some(address) = self.node_address(conn, node) else { return };
        self.rt.spawn(async move {
            let r = root(address, "updates".into(), 400, |_| {}).await.and_then(|said| ssh::read_updates(&said).ok_or("The host gave an answer that Crawlspace does not understand.".into()));
            done(Done::Node(key.0, key.1, r));
        });
    }

    fn upgrade_node(&mut self, conn: &str, node: &str) {
        let key = (conn.to_string(), node.to_string());
        let address = self.node_address(conn, node);
        let Some(n) = self.sheets.nodes.get_mut(&key).filter(|n| !n.busy) else { return };
        n.busy = true;
        n.log.clear();
        if self.demo {
            n.log = vec!["Unpacking pve-manager (9.1.4)".into(), "Setting up pve-manager (9.1.4)".into()];
            slint::Timer::single_shot(Duration::from_secs(2), move || done(Done::Upgraded(key.0.clone(), key.1.clone(), Ok(()))));
        } else if let Some(address) = address {
            self.rt.spawn(async move {
                let told = key.clone();
                let r = root(address, "upgrade".into(), 2 * 3600, move |l| done(Done::NodeLine(told.0.clone(), told.1.clone(), l.into()))).await;
                done(Done::Upgraded(key.0, key.1, r.map(|_| ())));
            });
        }
        self.show_sheets();
    }

    // ------------------------------------------------------------ now and then

    /// Called every two seconds.
    pub fn sheets_tick(&mut self) {
        if self.sheets.copied && self.copied.is_none() {
            self.sheets.copied = false;
            self.show_sheets();
        }
        if let Some(at @ At::App(..)) = self.sheets.stack.last().filter(|_| self.sheets.follow).cloned() {
            self.read_app(at, false);
        }
        if self.demo {
            return;
        }
        let at = *self.sheets.tidy_at.get_or_insert_with(|| Instant::now() + Duration::from_secs(300));
        if Instant::now() >= at && !self.nas.is_busy() && !self.nas.is_open() {
            self.tidy_versions();
            self.tidy_copies();
        }
        self.look_certificates(false);
        self.weekly_tick();
    }

    fn weekly_tick(&mut self) {
        let ready = self.sheets.weekly.is_empty() && self.updating.is_empty() && self.hosts.iter().all(|h| h.link != Link::Connecting);
        if !ready || !self.settings.weekly.is_due(&chrono::Local::now()) {
            return;
        }
        let all: Vec<One> = self.servers().into_iter().filter(|s| self.settings.weekly.takes(&s.target) && self.settings.known_servers.contains(&s.target)).collect();
        // (right after the start nothing may be known yet: then a bit later)
        if all.is_empty() || all.iter().any(|s| self.care.get(&s.target).is_some_and(|c| c.is_busy())) {
            return;
        }
        log::info!("weekly updates of {} servers", all.len());
        self.settings.weekly.last = chrono::Utc::now().timestamp();
        self.save();
        self.sheets.weekly = all.iter().map(|s| s.target.clone()).collect();
        self.update_these(all.into_iter().map(|s| (s.id, s.vmid)).collect());
    }

    /// The updates of a server ended that the weekly plan began. True: it restarts now, and the
    /// next one waits for that.
    pub fn weekly_done(&mut self, target: &str, job: &Job, r: &Result<(), String>) -> bool {
        if !self.sheets.weekly.iter().any(|t| t == target) {
            return false;
        }
        let report = self.care.get(target).and_then(|c| c.report());
        let needs = report.is_some_and(|r| r.restart);
        let text = match (r, job) {
            (Err(why), Job::Restart) => format!("Updated, but the restart failed. {why}"),
            (Err(why), _) => why.clone(),
            (Ok(()), _) => report.and_then(|r| r.last.as_ref()).map(|w| w.about("").trim_start_matches(", ").to_string()).unwrap_or("Updated".into()),
        };
        let mut text = text.chars().next().map(|c| c.to_uppercase().collect::<String>() + &text[c.len_utf8()..]).unwrap_or_default();
        if *job == Job::Update && r.is_ok() && needs && self.settings.weekly.restart {
            if let Some(s) = self.servers().into_iter().find(|s| s.target == target) {
                self.start_job(&s.id, s.vmid, Job::Restart);
                return true;
            }
        }
        if *job == Job::Restart && r.is_ok() {
            text += ". Restarted";
        } else if needs {
            text += ". It needs a restart";
        }
        self.settings.weekly.done.insert(target.into(), weekly::Done { at: chrono::Utc::now().timestamp(), text, failed: r.is_err() });
        self.sheets.weekly.retain(|t| t != target);
        if r.is_err() && *job == Job::Restart {
            let left = std::mem::take(&mut self.sheets.weekly);
            for t in &left {
                self.settings.weekly.done.insert(t.clone(), weekly::Done { at: chrono::Utc::now().timestamp(), text: "Not updated, because another server did not come back first".into(), failed: true });
            }
            let name = self.servers().into_iter().find(|s| s.target == target).map_or(target.to_string(), |s| s.name);
            if !self.demo {
                tray::notify("The Weekly Updates Stopped", &format!("{name}: {}", r.as_ref().err().cloned().unwrap_or_default()));
            }
        } else if self.sheets.weekly.is_empty() && !self.demo {
            let w = &self.settings.weekly;
            match w.done.values().filter(|d| d.failed && d.at >= w.last).count() {
                0 => tray::notify("The Weekly Updates Are Done", "All servers that it takes care of are up to date."),
                n => tray::notify("The Weekly Updates Are Done", &format!("{n} server{} not updated. The page Weekly Updates says why.", if n == 1 { " was" } else { "s were" })),
            }
        }
        self.save();
        false
    }

    // ------------------------------------------------------------ the settings as a file

    fn say_file(&self, text: &str, bad: bool) {
        if let Some(w) = &self.main {
            w.set_file_message(text.into());
            w.set_file_bad(bad);
        }
    }

    fn save_file(&mut self) {
        let text = self.settings.to_file();
        let name = format!("Crawlspace Settings {}.json", chrono::Local::now().format("%Y-%m-%d"));
        // (the dialog has a thread of its own, so that this one goes on)
        self.rt.spawn_blocking(move || {
            let r = sys::pick_place("Save the Settings", &name).map(|f| {
                std::fs::write(&f, text).map(|_| f.to_string_lossy().into_owned()).map_err(|e| {
                    log::error!("settings file: {e}");
                    "Windows could not write this file. Pick another folder.".to_string()
                })
            });
            done(Done::File(r));
        });
    }

    fn load_file(&mut self) {
        self.rt.spawn_blocking(|| {
            let r = sys::pick_file("Load Settings of Crawlspace").map(|f| {
                let small = std::fs::metadata(&f).is_ok_and(|m| m.len() < 2_000_000);
                let text = if small { std::fs::read_to_string(&f).ok() } else { None };
                text.ok_or("This file does not have settings of Crawlspace.".to_string())
            });
            done(Done::Loaded(r));
        });
    }

    fn take_file(&mut self, text: &str) -> Result<usize, String> {
        let new = self.settings.from_file(text)?;
        if self.demo {
            return Err("This is the demo, so nothing was loaded.".into());
        }
        // (what it replaces can be had back)
        if let Err(e) = std::fs::copy(&self.file, self.file.with_extension("json.before")) {
            log::warn!("settings before: {e}");
        }
        self.settings = new;
        self.save();
        self.runs.clear();
        self.hosts.clear();
        *self.pattern.lock().unwrap() = self.settings.names.clone();
        *self.orders.get_mut() = Orders::load(&self.settings.lists);
        self.show_ways();
        theme::set_appearance(&self.settings.appearance);
        for c in self.settings.connections.clone() {
            self.hosts.push(Host::new(&c.id, &c.name, &c.address));
            self.connect(&c);
        }
        self.connect_unifi();
        self.nas.list.clear();
        self.connect_nas();
        self.appearance_changed();
        let without = self.settings.connections.iter().filter(|c| c.token_secret_enc.is_empty()).count() + self.settings.truenas.iter().filter(|t| t.key_enc.is_empty()).count() + self.settings.unifi.as_ref().is_some_and(|u| u.password_enc.is_empty()) as usize;
        if let Some(page) = self.main.as_ref().map(|w| w.get_page()) {
            self.open_main(page);
        }
        Ok(without)
    }

    // ------------------------------------------------------------ what comes back

    pub fn on_sheet(&mut self, d: Done) {
        match d {
            Done::Look(who, r) => {
                self.sheets.asking.remove(&who);
                match (*r, self.sheets.looks.get(&who)) {
                    // (what is known stays, also when one answer is missing)
                    (Err(why), Some(Ok(_))) => log::info!("{}: {why}", who.1),
                    (r, _) => {
                        if let Ok(l) = &r {
                            use crawlspace::core::hardware::Certificates;
                            if l.hardware.certificates != Certificates::Old {
                                self.sheets.old.remove(&who);
                            }
                        }
                        self.sheets.looks.insert(who, r);
                    }
                }
            }
            Done::Step(who, text) => {
                if let Some(s) = self.sheets.working.get_mut(&who) {
                    *s = text;
                }
            }
            Done::Worked(who, t, r) => return self.task_done(who, t, r),
            Done::Certificates(all) => self.sheets.old = all.into_iter().collect(),
            Done::Free(typed, free) => {
                if self.sheets.typed == typed {
                    self.sheets.free = Some(free);
                }
            }
            Done::Details(at, all, d) => {
                self.sheets.reading = false;
                if self.sheets.stack.last() == Some(&at) {
                    match (d, &mut self.sheets.details) {
                        (Some(d), Some(now)) if !all => now.log = d.log,
                        (Some(d), now) => *now = Some(d),
                        (None, now @ None) => *now = Some(Details { log: vec!["The server did not answer.".into()], ..Default::default() }),
                        _ => {}
                    }
                }
            }
            Done::Temperatures(address, all) => drop(self.sheets.temps.insert(address, all)),
            Done::Versions(nas, id, r) => match r {
                Ok(all) => drop(self.sheets.versions.insert((nas, id), all)),
                Err(why) => return self.say_sheet(&why, true),
            },
            Done::Dropped(nas, id, n, why) => {
                self.sheets.pressed.retain(|p| p.0 != nas || !p.1.starts_with("version "));
                let name = id.rsplit('/').next().unwrap_or_default().to_string();
                self.record(About::Backup, format!("Deleted an Older Version of {name}"), why.clone().unwrap_or_default(), n == 0);
                self.read_versions(&nas, &id);
                self.look_again();
                if let Some(why) = why {
                    return self.say_sheet(&why, true);
                }
            }
            Done::Nas(address, key, r) => {
                self.sheets.pressed.retain(|p| (&p.0, &p.1) != (&address, &key));
                let (what, name) = key.split_once(' ').unwrap_or_default();
                if what == "scrub" {
                    self.record(About::Disk, format!("Started a Check of All Files on {name}"), r.as_ref().err().cloned().unwrap_or_default(), r.is_err());
                }
                if what == "night" {
                    let (id, short_name) = (name.to_string(), name.rsplit('/').next().unwrap_or_default());
                    let days = r.as_ref().ok().and_then(|r| r.nights.iter().find(|n| n.0 == id)).map(|n| n.1);
                    let title = match (&r, days) {
                        (Err(_), _) => format!("Nightly Versions of {short_name}"),
                        (_, Some(d)) => format!("{short_name} Keeps a Version Each Night for {d} Days"),
                        _ => format!("{short_name} Keeps No Nightly Versions Any More"),
                    };
                    self.record(About::Backup, title, r.as_ref().err().cloned().unwrap_or_default(), r.is_err());
                }
                match r {
                    Ok(r) => self.nas.renew(&address, *r),
                    Err(why) => return self.say_sheet(&why, true),
                }
                if what == "night" {
                    // (a backup shares them, or needs its own again)
                    self.tidy_copies();
                }
                self.warn("");
            }
            Done::Tidied(address, n, backup) => {
                if n > 0 {
                    self.record(About::Backup, format!("Deleted {n} Older Version{} on {}", if n == 1 { "" } else { "s" }, short(&address)), if backup { "Taken for a backup, and older than you set for it" } else { "Taken by Crawlspace before permissions changed, and kept as long as you set" }, false);
                    self.sheets.versions.retain(|k, _| k.0 != address);
                    self.look_again();
                }
            }
            Done::Opened(why) => {
                if let Some(why) = why {
                    return self.say_sheet(&why, true);
                }
            }
            Done::Deleted(nas, id, r, now) => {
                let name = id.rsplit('/').next().unwrap_or_default().to_string();
                if let Some(now) = now {
                    self.nas.renew(&nas, *now);
                }
                self.record(About::Share, format!("Deleted the Dataset {name}"), r.as_ref().err().cloned().unwrap_or_default(), r.is_err());
                match r {
                    Ok(()) => self.say_nas(&format!("{name} is deleted."), false),
                    Err(why) => self.say_nas(&why, true),
                }
                self.show_nas();
            }
            Done::Node(conn, node, r) => {
                let n = self.sheets.nodes.entry((conn, node)).or_default();
                match r {
                    Ok((all, restart)) => (n.packages, n.restart) = (Some(Ok(all)), restart),
                    Err(why) => n.packages = Some(Err(why)),
                }
            }
            Done::NodeLine(conn, node, line) => {
                if let Some(n) = self.sheets.nodes.get_mut(&(conn, node)).filter(|_| !line.trim().is_empty()) {
                    n.log.push(line.chars().take(200).collect());
                    let extra = n.log.len().saturating_sub(200);
                    n.log.drain(..extra);
                }
            }
            Done::Upgraded(conn, node, r) => {
                if let Some(n) = self.sheets.nodes.get_mut(&(conn.clone(), node.clone())) {
                    n.busy = false;
                }
                self.record(About::Updates, format!("Updated the Proxmox Host {node}"), r.as_ref().err().cloned().unwrap_or_default(), r.is_err());
                if let Some(run) = self.runs.get(&conn) {
                    run.wake.notify_one();
                }
                self.ask_node(&conn, &node);
                match r {
                    Ok(()) => self.say_sheet(&format!("{node} is updated."), false),
                    Err(why) => self.say_sheet(&why, true),
                }
            }
            Done::File(None) | Done::Loaded(None) => {}
            Done::File(Some(r)) => match r {
                Ok(at) => self.say_file(&format!("Saved as {at}. Tokens, passwords and keys are not in it."), false),
                Err(why) => self.say_file(&why, true),
            },
            Done::Loaded(Some(r)) => match r.and_then(|t| self.take_file(&t)) {
                Ok(0) => self.say_file("The settings are loaded.", false),
                Ok(n) => self.say_file(&format!("The settings are loaded. {n} connection{} a token or password again: edit {} on the Connections page.", if n == 1 { " needs" } else { "s need" }, if n == 1 { "it" } else { "them" }), false),
                Err(why) => self.say_file(&why, true),
            },
        }
        self.show_sheets();
    }

    /// The warnings that count, as they were told.
    pub fn told_items(&self) -> Vec<Item> {
        self.items().into_iter().filter(|i| i.state == Is::Bad && (self.demo || self.settings.warned.contains(&i.key)) && !self.is_dismissed(&i.key)).collect()
    }

    pub fn is_dismissed(&self, key: &str) -> bool {
        self.settings.dismissed.iter().any(|d| d.key == key)
    }

    /// Those that the user dismissed and that are still true, and when that was.
    fn dismissed_items(&self) -> Vec<(Item, i64)> {
        self.items().into_iter().filter(|i| i.state == Is::Bad).filter_map(|i| Some((self.settings.dismissed.iter().find(|d| d.key == i.key)?.at, i))).map(|(at, i)| (i, at)).collect()
    }

    /// Nothing is heard of this warning until it gets worse.
    fn dismiss(&mut self, key: &str) {
        let Some(i) = self.items().into_iter().find(|i| i.key == key && i.state == Is::Bad) else { return };
        self.settings.dismissed.retain(|d| d.key != key);
        self.settings.dismissed.push(crawlspace::core::watch::Dismissed { key: i.key, at: chrono::Utc::now().timestamp(), marks: i.marks });
        self.save();
        self.warn("");
    }

    fn show_again(&mut self, key: &str) {
        self.settings.dismissed.retain(|d| d.key != key);
        self.save();
        self.warn("");
    }

    /// The state of an app as the list shows it.
    pub fn has_web(&self, target: &str, a: &One_) -> bool {
        a.state == AppState::On && pages::web(target.split('@').nth(1).unwrap_or_default(), a).is_some()
    }
}
