//! The TrueNAS servers: connecting one, and the page of the shares with the servers that mount
//! them.

use super::*;
use super::people::made_up;
use crate::{BulkRow, ChangeRow, FoundRow, PickRow, Shares, WhoRow};
use crawlspace::core::accounts::{self, listed};
use crawlspace::core::nas::{self as shares, Change, Dataset, Reading as Read, Wish};
use crawlspace::core::rights::{Level, Who};
use crawlspace::core::settings::{OpenChange, Truenas};
use crawlspace::core::ubuntu::{Mount, Share};
use crawlspace::net::nas::{is_there, Deed, Nas, Secret};
use crawlspace::net::ubuntu::Job;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub struct One {
    pub client: Arc<Nas>,
    pins: Arc<Mutex<PinState>>,
    pub reading: Option<Read>,
    problem: String,
    busy: bool,
    /// Its key could be read.
    can_ask: bool,
}

impl One {
    pub fn problem(&self) -> &str {
        &self.problem
    }

    pub fn is_reading(&self) -> bool {
        self.busy
    }

    pub fn answers(&self) -> bool {
        self.reading.is_some() && self.problem.is_empty()
    }
}

#[derive(Default)]
pub struct All {
    /// By address, as in the settings.
    pub list: BTreeMap<String, One>,
    /// The dataset whose page is open, or several that are changed at once.
    edits: Vec<Edit>,
    /// What was picked for all of those.
    many: Option<Many>,
    /// The names for everybody that a reset leaves out unless the user picks them, though they
    /// have access now: old permissions are full of them, and nobody asked for that.
    shut: Vec<&'static str>,
    /// Those that wait until the one before them is changed, and how it went with the others.
    queue: VecDeque<Edit>,
    done: Vec<Outcome>,
    apply: Option<Apply>,
    /// The datasets that are picked in the list, as TrueNAS and id, while some can be.
    picked: Option<BTreeSet<(String, String)>>,
    /// Those that a backup is started for, on the TrueNAS that Copies.of names.
    pub(super) backing: Vec<String>,
    /// Setting up or changing a copy, which is work on two of them.
    pub(super) copying: bool,
    /// The addresses of the names that servers and TrueNAS go by.
    places: BTreeMap<String, Vec<String>>,
}

impl All {
    /// A dataset is open.
    pub fn is_open(&self) -> bool {
        !self.edits.is_empty()
    }

    /// The one dataset whose page is open, as TrueNAS and id.
    pub fn opened_dataset(&self) -> Option<(String, String)> {
        let [e] = &self.edits[..] else { return None };
        Some((e.nas.clone(), e.id.clone()))
    }

    /// What a TrueNAS is like after something was done on it.
    pub fn renew(&mut self, address: &str, r: Read) {
        if let Some(o) = self.list.get_mut(address) {
            o.reading = Some(r);
        }
    }

    pub fn close(&mut self) {
        self.edits.clear();
        self.many = None;
        self.shut.clear();
    }

    pub fn readings(&self) -> impl Iterator<Item = (&String, &Read)> {
        self.list.iter().filter_map(|(a, o)| Some((a, o.reading.as_ref()?)))
    }

    /// The pools of each, and why one does not answer.
    pub fn spaces(&self) -> impl Iterator<Item = (&String, &[crawlspace::core::watch::Space], &str)> {
        self.list.iter().map(|(a, o)| (a, o.reading.as_ref().map(|r| &r.space[..]).unwrap_or_default(), o.problem.as_str()))
    }

    /// Those to read in the background, with what is known of them.
    pub fn quiet(&self) -> Vec<(String, Arc<Nas>, Option<Read>)> {
        self.list.iter().filter(|(_, o)| !o.busy && o.can_ask).map(|(a, o)| (a.clone(), o.client.clone(), o.reading.clone())).collect()
    }

    /// What such a reading found. False: something else happened in the meantime, so it is old.
    pub fn heard(&mut self, address: &str, was: Option<Read>, r: Result<Box<Read>, String>) -> bool {
        let busy = self.is_busy() || self.is_open();
        let Some(o) = self.list.get_mut(address).filter(|o| !busy && o.reading == was) else { return false };
        match r {
            Ok(r) => {
                o.reading = Some(*r);
                o.problem.clear();
            }
            Err(why) => o.problem = why,
        }
        true
    }

    pub fn is_busy(&self) -> bool {
        self.apply.is_some() || self.copying || self.list.values().any(|o| o.busy)
    }
}

/// The dataset that is open, and what the user picked.
struct Edit {
    nas: String,
    id: String,
    /// What there was when it was opened.
    read: Wish,
    /// The same, or what taking over begins with.
    base: Wish,
    /// What the page began with.
    start: Wish,
    wish: Wish,
    /// By user@host, or by the host alone for one that Crawlspace does not look after: 0 not
    /// mounted, 1 read only, 2 read and change.
    servers: BTreeMap<String, i32>,
    /// By name, where it is not as before.
    people: BTreeMap<String, Level>,
    /// The servers get what they need in all of its folders.
    mend: bool,
    plan: Plan,
}

impl Edit {
    fn is_touched(&self) -> bool {
        self.wish != self.start || !self.servers.is_empty() || self.mend
    }
}

/// What was picked for several datasets. What is not in it stays as it is in each of them.
#[derive(Default)]
struct Many {
    smb: Option<bool>,
    nfs: Option<bool>,
    servers: BTreeMap<String, i32>,
    people: BTreeMap<String, Level>,
}

/// How it went with one of them.
struct Outcome {
    nas: String,
    name: String,
    problems: Vec<String>,
    notes: Vec<String>,
}

#[derive(Default)]
struct Plan {
    /// Servers that let go of the share first, then the changes on the NAS, then the servers
    /// that mount it: at a folder where it is now in another way, or anew.
    off: Vec<(String, String)>,
    changes: Vec<Change>,
    on: Vec<(String, Option<String>, Share)>,
    problem: String,
}

impl Plan {
    fn is_empty(&self) -> bool {
        self.off.is_empty() && self.changes.is_empty() && self.on.is_empty()
    }
}

struct Apply {
    nas: String,
    path: String,
    name: String,
    /// The servers whose jobs still run.
    waiting: Vec<String>,
    changes: Vec<Change>,
    /// The NFS shares that the changes were made for.
    seen: Vec<shares::Nfs>,
    on: Vec<(String, Option<String>, Share)>,
    /// What a server let go of, which comes back if the rest does not work: the folder and its
    /// lines in fstab.
    gone: Vec<(String, String, String)>,
    step: Phase,
    problems: Vec<String>,
    /// What is good to know, though it worked.
    notes: Vec<String>,
    /// Something could not be put back, so it stays written down.
    lost: bool,
}

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    LettingGo,
    Mounting,
    PuttingBack,
}

pub enum Done {
    Found(Vec<(String, String, bool)>),
    Places(Vec<(String, Vec<String>)>),
    /// The address, the user, and the one that was edited or "".
    Connected(String, String, String, Result<Box<(String, bool, String, Read)>, String>),
    Read(String, Result<Box<Read>, String>),
    /// What was asked for is done or not, and what there is now. The last: whether it was the
    /// changes of the open dataset.
    Changed(String, Result<(), String>, Option<Box<Read>>, What),
}

pub enum What {
    Shares,
    /// With the notice for when it worked, and whether the page of the copy ends with it.
    Copy(String, bool),
    /// An interrupted change was undone on the TrueNAS.
    Undone,
    Ssh,
    Dataset,
}

pub enum Click {
    Open(String, String),
    /// From the right-click menu in the list.
    Quick(String, String, String),
    Smb(bool),
    Nfs(bool),
    Edited,
    /// The person or group, and which of the levels in its list.
    Person(String, i32),
    /// The servers get into the folders that are closed to them.
    Mend,
    /// People (1) or servers (2) are added.
    StartAdd(i32),
    PickAdd(i32, bool),
    Add,
    UseUsual,
    StartReset(bool),
    Reset,
    PickAll(String, bool),
    /// All below one heading, when those are not the servers.
    PickGroup(String, bool),
    Select(bool),
    SelectAll,
    Pick(String, String, bool),
    Bulk(String),
    BackUp,
    /// The server by its user@host or its host, and what it may do.
    Server(String, i32),
    /// Undoes the change that was interrupted, or leaves all as it is now.
    PutBack,
    LeaveIt,
    TakeOver,
    Copy(super::copies::Click),
    Apply,
    Cancel,
    Refresh,
    Ssh(String),
    CloseNotice,
    NewDataset(String),
    MakeDataset,
    Connect,
    /// Opens the view for one that is connected, or for a new one.
    Edit(String),
    Remove(String),
}

/// The rows that can be picked, as they are kept in `picked`.
fn keys(rows: impl Iterator<Item = crate::DatasetRow>) -> BTreeSet<(String, String)> {
    rows.filter(view::can_pick).map(|d| (d.nas.to_string(), d.id.to_string())).collect()
}

pub fn wire(w: &MainWindow) {
    let g = w.global::<Shares>();
    let send = |c| click(super::Click::Nas(c));
    g.on_quick(move |n, d, what| send(Click::Quick(n.into(), d.into(), what.into())));
    g.on_open(move |n, d| send(Click::Open(n.into(), d.into())));
    g.on_switch_smb(move |on| send(Click::Smb(on)));
    g.on_switch_nfs(move |on| send(Click::Nfs(on)));
    g.on_person_how(move |key, how| send(Click::Person(key.into(), how)));
    g.on_mend(move || send(Click::Mend));
    g.on_start_add(move |what| send(Click::StartAdd(what)));
    g.on_pick_add(move |i, on| send(Click::PickAdd(i, on)));
    g.on_add(move || send(Click::Add));
    g.on_use_usual(move || send(Click::UseUsual));
    g.on_start_reset(move |on| send(Click::StartReset(on)));
    g.on_reset(move || send(Click::Reset));
    g.on_pick_all(move |n, on| send(Click::PickAll(n.into(), on)));
    g.on_pick_group(move |title, on| send(Click::PickGroup(title.into(), on)));
    g.on_select(move |on| send(Click::Select(on)));
    g.on_select_all(move || send(Click::SelectAll));
    g.on_pick(move |n, d, on| send(Click::Pick(n.into(), d.into(), on)));
    g.on_start_bulk(move |what| send(Click::Bulk(what.into())));
    g.on_back_up(move || send(Click::BackUp));
    g.on_edited(move || send(Click::Edited));
    g.on_server_how(move |key, how| send(Click::Server(key.into(), how)));
    g.on_put_back(move || send(Click::PutBack));
    g.on_leave_it(move || send(Click::LeaveIt));
    g.on_take_over(move || send(Click::TakeOver));
    g.on_apply(move || send(Click::Apply));
    g.on_cancel(move || send(Click::Cancel));
    g.on_refresh(move || send(Click::Refresh));
    g.on_ssh(move |n| send(Click::Ssh(n.into())));
    g.on_close_notice(move || send(Click::CloseNotice));
    g.on_new_dataset(move |n| send(Click::NewDataset(n.into())));
    g.on_make_dataset(move || send(Click::MakeDataset));
    g.on_connect(move || send(Click::Connect));
    g.on_edit(move |n| send(Click::Edit(n.into())));
    g.on_remove(move |n| send(Click::Remove(n.into())));
}

pub(super) fn host_of(address: &str) -> &str {
    address.split(':').next().unwrap_or_default()
}

impl App {
    /// The entry in fstab for this folder of this NAS, by whatever name or address it is there.
    pub(super) fn mount_of<'a>(&self, mounts: &'a [Mount], nas: &str, path: &str) -> Option<&'a Mount> {
        let nas = host_of(nas);
        let at = |h: &str| self.nas.places.get(&h.to_lowercase());
        let same = |s: &str| s.eq_ignore_ascii_case(nas) || at(s).zip(at(nas)).is_some_and(|(a, b)| a.iter().any(|x| b.contains(x)));
        mounts.iter().find(|m| m.source.replace(r"\040", " ").rsplit_once(":/").is_some_and(|(s, p)| m.kind.starts_with("nfs") && same(s) && format!("/{}", p.trim_end_matches('/')) == path))
    }

    /// Asks DNS where the servers and the TrueNAS are, as shares and fstab may have addresses.
    fn look_up_places(&mut self) {
        let mut names: Vec<String> = self.nas.list.keys().map(|a| host_of(a).to_lowercase()).collect();
        for s in self.servers() {
            names.extend(s.target.split('@').nth(1).map(str::to_lowercase));
            let report = self.care.get(&s.target).and_then(|c| c.report());
            names.extend(report.iter().flat_map(|r| &r.mounts).filter(|m| m.kind.starts_with("nfs")).filter_map(|m| Some(m.source.rsplit_once(":/")?.0.to_lowercase())));
        }
        names.retain(|n| !n.is_empty() && !self.nas.places.contains_key(n));
        names.sort();
        names.dedup();
        if names.is_empty() {
            return;
        }
        if self.demo {
            let known: Vec<(String, String)> = machines::shown(&self.hosts).flat_map(|h| &h.reading.machines).filter_map(|m| Some((m.address()?.to_lowercase(), m.guest.address.clone()?))).collect();
            self.nas.places.extend(names.into_iter().map(|n| (n.clone(), known.iter().filter(|k| k.0 == n).map(|k| k.1.clone()).collect())));
            return;
        }
        self.rt.spawn(async move {
            let asked: Vec<_> = names.into_iter().map(|n| tokio::spawn(async move {
                let all = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((n.trim_matches(['[', ']']).to_string(), 0))).await;
                let all = all.ok().and_then(|r| r.ok()).map(|r| r.map(|a| a.ip().to_string()).collect()).unwrap_or_default();
                (n, all)
            })).collect();
            let mut found = vec![];
            for a in asked {
                found.extend(a.await);
            }
            push(Cmd::Nas(Done::Places(found)));
        });
    }

    /// The DNS name of the only server at an address.
    fn name_at(&self, ip: &str) -> Option<String> {
        let mut all = self.servers().into_iter().filter_map(|s| Some(s.target.split('@').nth(1)?.to_lowercase())).filter(|n| self.nas.places.get(n).is_some_and(|p| p.iter().any(|x| x == ip)));
        all.next().filter(|first| all.all(|n| n == *first))
    }

    /// What taking over the shares of the open dataset would begin with.
    fn offer(&self, e: &Edit) -> Option<Result<Wish, String>> {
        let (r, d) = self.dataset(&e.nas, &e.id)?;
        shares::take_over(r, d, &self.usual_network(r), |ip| self.name_at(ip))
    }

    fn usual_network(&self, r: &Read) -> String {
        r.nfs.iter().flat_map(|s| &s.networks).next().cloned().or_else(|| self.own.values().next().map(|ip| shares::network_of(*ip))).unwrap_or_default()
    }

    /// Only plans it, like everything else on the page: Save does it.
    fn take_over(&mut self) {
        let Some(mut wish) = self.nas.edits.first().filter(|e| e.wish.over.is_none()).and_then(|e| self.offer(e)?.ok()) else { return };
        let Some(e) = self.nas.edits.first_mut() else { return };
        // (what was picked for SMB stays)
        wish.smb = e.wish.smb;
        e.base = Wish { smb: e.base.smb, ..wish.clone() };
        e.wish = wish;
        e.servers.clear();
        self.fill_edit();
    }

    pub fn connect_nas(&mut self) {
        self.nas = All::default();
        if self.demo {
            let one = One { client: Arc::new(Nas::new("truenas.home.arpa", shares::ADMIN, Secret::Key(String::new()), Arc::default())), pins: Arc::default(), reading: Some(shares::demo()), problem: String::new(), busy: false, can_ask: true };
            self.nas.list.insert("truenas.home.arpa".into(), one);
            // (made by somebody else, a share for each server)
            let found = |id, host: &str| shares::Nfs { id, path: "/mnt/tank/backup".into(), enabled: true, hosts: vec![host.into()], ..Default::default() };
            let copy = crawlspace::core::copies::Copy {
                id: "tank/backups/truenas-archive".into(),
                path: "/mnt/tank/backups/truenas-archive".into(),
                used: 1434 << 30,
                task: Some(crawlspace::core::copies::Task { id: 1, source: "tank/archive".into(), host: "truenas.home.arpa".into(), days: 30, hour: 2, went: crawlspace::core::copies::Went::Good, at: Some(chrono::Local::now().timestamp_millis() - 3_600_000), whole: true, ..Default::default() }),
                empty: false,
            };
            let two = Read { copies: vec![copy], datasets: vec![Dataset { id: "tank/backup".into(), path: "/mnt/tank/backup".into(), used: 900 << 30, ..Default::default() }], space: vec![crawlspace::core::watch::Space { name: "tank".into(), used: 3110 << 30, total: 3725 << 30 }], smb: vec![], nfs: vec![found(1, "192.168.1.21"), found(2, "web.home.arpa")], ..shares::demo() };
            let one = One { client: Arc::new(Nas::new("truenas-2.home.arpa", shares::ADMIN, Secret::Key(String::new()), Arc::default())), pins: Arc::default(), reading: Some(two), problem: String::new(), busy: false, can_ask: true };
            self.nas.list.insert("truenas-2.home.arpa".into(), one);
            self.settings.truenas = ["truenas.home.arpa", "truenas-2.home.arpa"].map(|a| Truenas { address: a.into(), user: shares::ADMIN.into(), ..Default::default() }).to_vec();
            return;
        }
        for t in self.settings.truenas.clone() {
            let mut pins = PinState::default();
            if !t.fingerprint.is_empty() {
                pins.pinned.insert(host_of(&t.address).into(), t.fingerprint.clone());
            }
            let pins = Arc::new(Mutex::new(pins));
            let key = sys::unprotect(&t.key_enc).unwrap_or_else(|e| {
                log::error!("key of the TrueNAS: {e}");
                String::new()
            });
            let problem = if key.is_empty() { "The saved key can't be read. Remove the connection and add it again.".into() } else { String::new() };
            let client = Arc::new(Nas::new(&t.address, &t.user, Secret::Key(key), pins.clone()));
            let can_ask = problem.is_empty();
            self.nas.list.insert(t.address.clone(), One { client, pins, reading: None, problem, busy: false, can_ask });
        }
        self.read_nas();
    }

    pub fn read_nas(&mut self) {
        self.nas.places.clear();
        if self.demo {
            return self.show_nas();
        }
        let lost: Vec<String> = self.settings.truenas.iter().filter(|t| t.key_enc.is_empty()).map(|t| t.address.clone()).collect();
        for (address, one) in self.nas.list.iter_mut().filter(|(a, o)| !o.busy && !lost.contains(a)) {
            one.busy = true;
            let (address, client) = (address.clone(), one.client.clone());
            self.rt.spawn(async move {
                let mut r = client.read().await;
                if let Ok(r) = &mut r {
                    // (no change can start while it is read)
                    client.describe(r).await;
                }
                push(Cmd::Nas(Done::Read(address, r.map(Box::new))));
            });
        }
        self.show_nas();
    }

    /// The user to sign in with by SSH.
    pub fn nas_user(&self, address: &str) -> String {
        self.settings.truenas.iter().find(|t| host_of(&t.address).eq_ignore_ascii_case(address)).map_or(shares::ADMIN.into(), |t| t.user.clone())
    }

    pub fn show_nas(&self) {
        let Some(w) = self.main.as_ref().filter(|w| matches!(w.get_page(), 2 | 7 | 12)) else { return };
        if w.get_page() == 12 {
            self.show_copy();
            return self.show_sheets();
        }
        let key = sys::public_key().and_then(|k| std::fs::read_to_string(k).ok()).unwrap_or_default();
        let rows = self
            .nas
            .list
            .iter()
            .map(|(address, o)| {
                let ready = o.reading.as_ref().map(|r| r.on.iter().any(|s| s == "ssh") && (self.demo || shares::has_key(&r.keys, &key)));
                let row = view::nas_row(address, o.reading.as_ref(), &o.problem, o.busy, |r, d| self.about(address, r, d));
                crate::NasRow { ssh: match ready { Some(true) => "Open SSH", Some(false) => "Set Up SSH", None => "" }.into(), ..row }
            })
            .collect();
        view::nas(&w.global::<Shares>(), rows, &mut self.orders.borrow_mut().shares);
        let open = self.settings.open_change.as_ref().filter(|_| self.nas.apply.is_none());
        w.global::<Shares>().set_interrupted(open.map(|c| {
            let who = if c.lines.is_empty() { String::new() } else { format!(", and {} its mount", c.lines.iter().map(|l| self.servers().into_iter().find(|s| s.target == l.0).map_or(l.0.clone(), |s| s.name)).collect::<Vec<_>>().join(" and ")) };
            format!("The last change of {} on {} was not finished. Put Back gives it the NFS shares from before{who}.", c.path, c.nas)
        }).unwrap_or_default().into());
        self.show_picked();
        self.show_edit();
        self.show_copy();
    }

    /// What the list says about a dataset.
    fn about(&self, nas: &str, r: &Read, d: &Dataset) -> view::About {
        let base = Wish::of(r, d);
        let mut who: Vec<(String, Level)> = vec![];
        let rights = self.people.all.get(nas);
        if let Some(r) = rights {
            who.extend(r.people(&d.path).into_iter().map(|(_, n, l)| (n, l)));
        }
        let mounted: Vec<(String, i32)> = self.servers().iter().map(|s| (s.name.clone(), self.has(nas, &base, &d.path, &s.target))).filter(|s| s.1 > 0).collect();
        who.extend(mounted.iter().map(|(n, how)| (n.clone(), Level::from_index(*how))));
        if base.all != Level::None {
            who.push(("every server".into(), base.all));
        }
        let closed = rights.is_some_and(|r| r.short(&d.path).is_some()) || self.people.closed.get(nas).is_some_and(|all| all.contains(&d.path));
        let names: Vec<String> = mounted.into_iter().map(|m| m.0).collect();
        view::About {
            who: match accounts::who_can(&who) {
                t if t.is_empty() && rights.is_some_and(|r| r.acls.contains_key(&d.path)) => "Nobody has access".into(),
                t => t,
            },
            trouble: if closed { format!("{} can\u{2019}t open some folders in it. Open it to solve that", if names.is_empty() { "Servers".into() } else { listed(&names) }) } else { String::new() },
            working: self.people.is_resetting(nas, &d.path),
            picked: self.nas.picked.as_ref().is_some_and(|p| p.contains(&(nas.to_string(), d.id.clone()))),
        }
    }

    // ---- several at once

    /// How many are picked, and what can be done with all of them.
    fn show_picked(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        let Some(picked) = &self.nas.picked else { return g.set_selecting(false) };
        let there: Vec<&(String, String)> = picked.iter().filter(|(nas, id)| self.dataset(nas, id).is_some()).collect();
        g.set_selected(if there.is_empty() { "Pick the datasets that you want to change together.".into() } else { {
            let shown = view::datasets_in_view(&g);
            arrange::selected(there.len(), there.iter().filter(|(nas, id)| shown.iter().any(|d| d.nas == nas.as_str() && d.id == id.as_str())).count())
        } }.into());
        let mut all = vec![];
        if !there.is_empty() {
            all.push("Change");
            if self.nas.list.len() > 1 && there.iter().all(|(nas, id)| *nas == there[0].0 && self.copy_of(nas, id).is_none()) {
                all.push("Back Up");
            }
            if there.iter().all(|(nas, id)| self.dataset(nas, id).is_some_and(|(_, d)| self.people.all.get(nas).is_some_and(|r| r.acls.contains_key(&d.path)))) {
                all.push("Reset Permissions");
            }
        }
        // (the same buttons stay, so that none is pressed by mistake)
        use slint::Model;
        if g.get_bulk().iter().map(|b| b.text.to_string()).ne(all.iter().map(|t| t.to_string())) {
            g.set_bulk(ModelRc::new(VecModel::from(all.into_iter().map(|t| BulkRow { text: t.into(), ..Default::default() }).collect::<Vec<_>>())));
        }
        g.set_selecting(true);
    }

    fn bulk(&mut self, what: &str) {
        let Some(picked) = self.nas.picked.take() else { return };
        let all: Vec<(String, String)> = picked.into_iter().filter(|(nas, id)| self.dataset(nas, id).is_some()).collect();
        match what {
            "Back Up" => {
                if let Some((nas, _)) = all.first().cloned() {
                    self.on_copy_click(super::copies::Click::BackUp(nas, all.into_iter().map(|a| a.1).collect()));
                }
            }
            "Change" => self.open_datasets(all, false),
            _ => self.open_datasets(all, true),
        }
        self.show_nas();
    }

    /// A dataset by its name, and more of it where another one has the same.
    fn called(&self, nas: &str, id: &str) -> String {
        let last = |id: &str| id.rsplit('/').next().unwrap_or_default().to_string();
        let name = last(id);
        let same: Vec<&String> = self.nas.readings().flat_map(|(a, r)| r.datasets.iter().map(move |d| (a, d))).filter(|(_, d)| last(&d.id) == name).map(|(a, _)| a).collect();
        let place = host_of(nas).split('.').next().unwrap_or_default();
        match same.iter().filter(|a| **a == nas).count() {
            _ if same.len() < 2 => name,
            0 | 1 => format!("{name} on {place}"),
            _ if self.nas.list.len() > 1 => format!("{id} on {place}"),
            _ => id.into(),
        }
    }

    pub(super) fn say_nas(&self, text: &str, bad: bool) {
        if let Some(w) = &self.main {
            w.global::<Shares>().set_notice(text.into());
            w.global::<Shares>().set_notice_bad(bad);
        }
    }

    // ---- the open dataset

    pub(super) fn dataset(&self, nas: &str, id: &str) -> Option<(&Read, &Dataset)> {
        let r = self.nas.list.get(nas)?.reading.as_ref()?;
        Some((r, r.datasets.iter().find(|d| d.id == id)?))
    }

    fn begin(&self, nas: String, id: String) -> Option<Edit> {
        let (r, d) = self.dataset(&nas, &id)?;
        let base = Wish::of(r, d);
        let mut wish = base.clone();
        if !base.nfs {
            // like the other shares on it
            wish.owner = r.usual_owner();
        }
        // (for when it is opened to all)
        if base.all == Level::None && (!base.nfs || r.access(d).is_some()) {
            wish.network = self.usual_network(r);
        }
        Some(Edit { nas, id, read: base.clone(), base, start: wish.clone(), wish, servers: BTreeMap::new(), people: BTreeMap::new(), mend: false, plan: Plan::default() })
    }

    /// The open datasets that no person can open after a reset. With their names, in this order.
    fn closed_after(&self, names: &[String]) -> Vec<String> {
        self.nas.edits.iter().zip(names).filter(|(e, _)| self.dataset(&e.nas, &e.id).is_some_and(|(_, d)| self.levels(e, &d.path).iter().all(|l| l.2 == Level::None))).map(|(_, n)| n.clone()).collect()
    }

    /// Whom the last reset was for, if they are still there.
    fn usual(&self) -> Vec<(String, Level)> {
        let is_there = |name: &str| self.nas.edits.iter().any(|e| self.dataset(&e.nas, &e.id).is_some_and(|(_, d)| self.levels(e, &d.path).iter().any(|l| l.1 == name)));
        self.settings.usual.iter().filter(|(n, _)| is_there(n)).map(|(n, l)| (n.clone(), Level::from_index(*l))).collect()
    }

    fn use_usual(&mut self) {
        let many = self.nas.many.is_some();
        for (name, level) in self.usual() {
            self.person_how(name, level as i32 + many as i32);
        }
    }

    /// Every dataset that can be picked: of those that the list shows now.
    fn pickable(&self) -> BTreeSet<(String, String)> {
        keys(self.main.as_ref().map(|w| view::datasets_in_view(&w.global::<Shares>())).unwrap_or_default().into_iter())
    }

    fn pick_these(&mut self, these: BTreeSet<(String, String)>, on: bool) {
        if let Some(p) = &mut self.nas.picked {
            if on { p.extend(these) } else { p.retain(|one| !these.contains(one)) };
        }
        self.show_nas();
    }

    /// Opens the page of the reset from that of the dataset, or goes back there.
    fn start_reset(&mut self, on: bool) {
        if on {
            self.shut_out();
        } else if let Some(e) = self.nas.edits.first_mut() {
            for name in std::mem::take(&mut self.nas.shut) {
                if e.people.get(name) == Some(&Level::None) {
                    e.people.remove(name);
                }
            }
        }
        if let Some(w) = &self.main {
            let g = w.global::<Shares>();
            g.set_reset_message(SharedString::new());
            g.set_inside(if on { 4 } else { 0 });
        }
        self.plan_edit();
        self.show_edit();
    }

    /// A reset begins without everybody, whatever the old permissions say.
    fn shut_out(&mut self) {
        let has = |name: &str| self.nas.edits.iter().any(|e| self.dataset(&e.nas, &e.id).is_some_and(|(_, d)| self.levels(e, &d.path).iter().any(|l| l.1 == name && l.2 != Level::None)));
        let shut: Vec<&'static str> = [accounts::EVERY_SMB, accounts::EVERYBODY].into_iter().filter(|n| has(n)).collect();
        let picked = match &mut self.nas.many {
            Some(m) => &mut m.people,
            None => match self.nas.edits.first_mut() {
                Some(e) => &mut e.people,
                None => return,
            },
        };
        // (what the user picked for it on the page of the dataset counts)
        self.nas.shut = shut.into_iter().filter(|n| !picked.contains_key(*n)).collect();
        for name in &self.nas.shut {
            picked.insert(name.to_string(), Level::None);
        }
    }

    /// The user picked something for people, besides what a reset leaves out by itself.
    fn picked_people(&self, people: &BTreeMap<String, Level>) -> bool {
        people.iter().any(|(n, l)| *l != Level::None || !self.nas.shut.contains(&n.as_str()))
    }

    /// Opens the page of one, or the one that changes several. `reset`: that of the reset.
    fn open_datasets(&mut self, all: Vec<(String, String)>, reset: bool) {
        if all.len() == 1 && self.nas.many.is_none() && self.nas.edits.first().is_some_and(|e| (&e.nas, &e.id) == (&all[0].0, &all[0].1)) {
            return;
        }
        let edits: Vec<Edit> = all.into_iter().filter_map(|(nas, id)| self.begin(nas, id)).collect();
        if edits.is_empty() {
            return;
        }
        self.nas.many = (edits.len() > 1).then(Many::default);
        self.nas.edits = edits;
        self.nas.shut.clear();
        if reset {
            self.shut_out();
        }
        self.look_up_places();
        if let Some(w) = &self.main {
            let g = w.global::<Shares>();
            g.set_smb_pick(0);
            g.set_nfs_pick(0);
            g.set_inside(if reset { 4 } else { 0 });
            g.set_straight(reset);
            g.set_adds_to(0);
            g.set_reset_message(SharedString::new());
            // (the lists of the one before)
            g.set_people(ModelRc::default());
            g.set_servers(ModelRc::default());
        }
        self.fill_edit();
        self.check_servers(false);
    }

    /// Puts what was picked into the text boxes and lists.
    fn fill_edit(&mut self) {
        self.plan_edit();
        let (Some(w), Some(e)) = (&self.main, self.nas.edits.first()) else { return };
        let g = w.global::<Shares>();
        let many = self.nas.many.is_some();
        if !many {
            let owners = self.owners();
            g.set_owner(owners.iter().position(|(_, o)| o.as_ref().map(|o| &o.0) == e.wish.owner.as_ref().map(|o| &o.0)).unwrap_or(0) as i32);
            g.set_owners(view::strings(owners.into_iter().map(|o| o.0)));
            g.set_network(e.wish.network.as_str().into());
            g.set_new_network(e.base.all == Level::None || e.wish.over.as_ref().is_some_and(|o| o.networks.is_empty()));
            g.set_all(e.wish.all as i32);
            g.set_smb(e.wish.smb);
            g.set_nfs(e.wish.nfs);
        }
        g.set_opened(if many { "many".into() } else { format!("{}/{}", e.nas, e.id) }.into());
        self.show_edit();
    }

    /// The users that files can belong to, with their groups. Nothing has to be picked: the first
    /// is made when it is needed.
    fn owners(&self) -> Vec<(String, Option<(String, String)>)> {
        let Some(e) = self.nas.edits.first() else { return vec![] };
        let mut all: Vec<(String, String)> = self.nas.list.get(&e.nas).and_then(|o| o.reading.as_ref()).into_iter().flat_map(|r| &r.people).map(|p| (p.name.clone(), p.group.clone())).filter(|p| ![shares::SERVERS, shares::ADMIN, "root", "apps"].contains(&p.0.as_str())).collect();
        all.extend(e.base.owner.clone().filter(|(u, _)| u != shares::SERVERS && !all.iter().any(|a| a.0 == *u)));
        let first = [("Automatic (servers)".to_string(), Some((shares::SERVERS.into(), shares::SERVERS.into()))), ("The User on the Server".to_string(), None)];
        first.into_iter().chain(all.into_iter().map(|o| (o.0.clone(), Some(o)))).collect()
    }

    /// How a server has it now: 0 not mounted, 1 read only, 2 read and change.
    fn has(&self, nas: &str, base: &Wish, path: &str, target: &str) -> i32 {
        let host = target.split('@').nth(1).unwrap_or_default();
        let mount = self.care.get(target).and_then(|c| c.report()).and_then(|r| self.mount_of(&r.mounts, nas, path));
        match mount {
            None => 0,
            Some(m) if !m.read_only && (base.all == Level::Change || base.writers.iter().any(|w| w.eq_ignore_ascii_case(host))) => 2,
            Some(_) => 1,
        }
    }

    /// Whether it was open to every server until now and will not be.
    fn closes(e: &Edit) -> bool {
        e.base.nfs && e.wish.nfs && e.base.all != Level::None && e.wish.all == Level::None
    }

    /// Those that Crawlspace does not look after: who is let in by name, and before the others are
    /// shut out, who is connected now. With what they may do and a line about them.
    fn others(&self, e: &Edit) -> Vec<(String, i32, String)> {
        let Some((r, d)) = self.dataset(&e.nas, &e.id) else { return vec![] };
        let hosts: Vec<String> = self.servers().iter().filter_map(|s| Some(s.target.split('@').nth(1)?.to_lowercase())).collect();
        let is_ours = |h: &str| hosts.iter().any(|x| *x == h.to_lowercase() || self.nas.places.get(x).is_some_and(|p| p.iter().any(|ip| ip == h)));
        let mut all: BTreeMap<String, (i32, String)> = BTreeMap::new();
        for (list, how) in [(&e.base.readers, 1), (&e.base.writers, 2)] {
            all.extend(list.iter().filter(|h| !is_ours(h)).map(|h| (h.to_lowercase(), (how, "Let in by name, but not one of your servers here".to_string()))));
        }
        if Self::closes(e) {
            for (ip, path) in &r.guests {
                let named = all.keys().any(|h| h == ip || self.nas.places.get(h).is_some_and(|p| p.contains(ip)));
                let new = match path.as_deref().map(|p| p.trim_end_matches('/')) {
                    _ if named || is_ours(ip) => continue,
                    Some(p) if p == d.path => (e.base.all as i32, "Uses it by NFS 3 now, and not one of your servers here"),
                    Some(_) => continue,
                    None => (0, "Connected to this TrueNAS by NFS now, but Crawlspace can't see what it uses"),
                };
                all.insert(ip.clone(), (new.0, new.1.into()));
            }
        }
        all.into_iter().map(|(h, (how, line))| (h.clone(), e.servers.get(&h).copied().unwrap_or(how), line)).collect()
    }

    /// Who uses it now, before it is closed for all that are not picked.
    fn closing(&self, e: &Edit, path: &str) -> String {
        if !Self::closes(e) {
            return String::new();
        }
        let (known, unknown): (Vec<_>, Vec<_>) = self.servers().into_iter().partition(|s| self.care.get(&s.target).is_some_and(|c| c.report().is_some()));
        let names = |all: Vec<String>| all.join(", ");
        let now: Vec<String> = known.iter().filter(|s| self.has(&e.nas, &e.base, path, &s.target) > 0).map(|s| s.name.clone()).collect();
        let mut text = if now.is_empty() { "None of the servers that Crawlspace checked mounts it now.".to_string() } else { format!("Mounted now on {}. They stay allowed, unless you pick No Access for them.", names(now)) };
        if !unknown.is_empty() {
            text += &format!(" Not checked: {}. If one of them uses it, press Add for it, or it loses the share.", names(unknown.into_iter().map(|s| s.name).collect()));
        }
        let strange: Vec<String> = self.others(e).into_iter().filter(|(h, how, _)| *how == 0 && !e.servers.contains_key(h)).map(|o| o.0).collect();
        if !strange.is_empty() {
            text += &format!(" Also connected to this TrueNAS: {}. If it uses this dataset, press Add for it, too.", names(strange));
        }
        text
    }

    /// Works out what has to be done.
    pub fn plan_edit(&mut self) {
        if let Some(m) = &self.nas.many {
            for e in &mut self.nas.edits {
                (e.wish.smb, e.wish.nfs) = (m.smb.unwrap_or(e.base.smb), m.nfs.unwrap_or(e.base.nfs));
                (e.servers, e.people) = (m.servers.clone(), m.people.clone());
            }
        }
        let plans: Vec<Plan> = self.nas.edits.iter().map(|e| self.plan_of(e)).collect();
        self.nas.edits.iter_mut().zip(plans).for_each(|(e, p)| e.plan = p);
    }

    /// Other levels for people, and for servers that can't open some folders.
    fn rights_of(&self, e: &Edit, d: &Dataset) -> Result<Option<Change>, String> {
        if e.people.is_empty() && !e.mend {
            return Ok(None);
        }
        let Some((r, acl)) = self.people.all.get(&e.nas).and_then(|r| Some((r, r.acls.get(&d.path)?))) else {
            return Err(format!("{} did not say who has access to {} yet.", e.nas, d.name()));
        };
        let known = r.people(&d.path);
        let mut new = vec![];
        for (name, level) in &e.people {
            match known.iter().find(|k| k.1 == *name) {
                Some((who, _, now)) if now != level => new.push((*who, name.clone(), *level)),
                Some(_) => {}
                // (they would get nothing there, and nobody would be told)
                None if *level != Level::None => return Err(format!("{} does not have {name} yet. Open {name} on the page Users and Groups and press Save, to have it there too.", e.nas)),
                None => {}
            }
        }
        if new.is_empty() && !e.mend {
            return Ok(None);
        }
        match acl.problem() {
            Some(why) => Err(format!("{why} Or use Reset Permissions, which starts clean with the access on this page.")),
            None => Ok(Some(Change::Rights { path: d.path.clone(), new })),
        }
    }

    fn plan_of(&self, e: &Edit) -> Plan {
        let mut p = Plan::default();
        let Some((r, d)) = self.dataset(&e.nas, &e.id) else { return p };
        let mut wish = e.wish.clone();
        let nas_host = host_of(&e.nas).to_string();
        // (shares that others made are left alone until they are taken over)
        let ours = !e.base.nfs || wish.over.is_some() || r.access(d).is_some();
        let is = |all: &[String], host: &str| all.iter().any(|w| w.eq_ignore_ascii_case(host));
        let set = |wish: &mut Wish, host: &str, how: i32| {
            wish.readers.retain(|w| !w.eq_ignore_ascii_case(host));
            wish.writers.retain(|w| !w.eq_ignore_ascii_case(host));
            match how {
                1 if wish.all == Level::None => wish.readers.push(host.into()),
                2 => wish.writers.push(host.into()),
                _ => {}
            }
        };
        for (host, how, _) in self.others(e) {
            let now = if is(&wish.writers, &host) { 2 } else { is(&wish.readers, &host) as i32 };
            if ours && how != now {
                set(&mut wish, &host, how);
            }
        }
        for s in self.servers() {
            let host = s.target.split('@').nth(1).unwrap_or_default().to_lowercase();
            let now = self.has(&e.nas, &e.base, &d.path, &s.target);
            let how = match (wish.nfs, e.base.nfs) {
                (true, _) => e.servers.get(&s.target).copied().unwrap_or(now),
                (false, true) => 0,
                // (a line in fstab for something that is not shared is not touched)
                (false, false) => now,
            };
            let mount = self.care.get(&s.target).and_then(|c| c.report()).and_then(|r| self.mount_of(&r.mounts, &e.nas, &d.path));
            if self.nas.many.is_some() && e.servers.get(&s.target).is_some_and(|h| *h != now) {
                if !wish.nfs && e.servers[&s.target] > 0 {
                    p.problem = format!("NFS is off for {}, so no server can mount it. Pick On for NFS.", d.name());
                } else if wish.nfs && !ours {
                    p.problem = format!("The NFS shares of {} were not made by Crawlspace. Open it on its own and press Take Over first.", d.name());
                }
            }
            if wish.nfs && ours && (how != now || e.servers.contains_key(&s.target)) {
                set(&mut wish, &host, how);
            }
            // (it could by the network until now, and nobody took that from it)
            let lost = wish.nfs && ours && e.base.all != Level::None;
            if lost && how == 2 && wish.all != Level::Change && !is(&wish.writers, &host) || lost && how == 1 && wish.all == Level::None && !is(&wish.readers, &host) {
                set(&mut wish, &host, how);
            }
            if wish.all != Level::None && e.wish.over.as_ref().is_some_and(|o| o.networks.is_empty()) && mount.is_some() {
                let inside = self.nas.places.get(&host).is_some_and(|p| p.iter().any(|ip| shares::is_in(&wish.network, ip)));
                if !inside && !is(&wish.writers, &host) && !is(&wish.readers, &host) {
                    p.problem = format!("{} mounts it and is not in this network, so it would lose it.", s.name);
                }
            }
            let fits = match (how, mount) {
                (0, None) => true,
                (0, Some(_)) => false,
                (_, None) => false,
                (_, Some(m)) => how == now || m.read_only == (how == 1),
            };
            if fits {
                continue;
            }
            if self.care.get(&s.target).is_some_and(|c| c.is_busy()) {
                p.problem = format!("{} is busy. Wait until that is done.", s.name);
            }
            if let Some(m) = mount {
                // (it would come back in another folder)
                if how > 0 && !m.target.starts_with("/mnt/") {
                    p.problem = format!("{} mounts it at {}. Press Change for it on the page of that server.", s.name, m.target);
                }
                if how == 0 {
                    p.off.push((s.target.clone(), m.target.clone()));
                }
            }
            if how > 0 {
                let name = mount.and_then(|m| m.target.strip_prefix("/mnt/")).unwrap_or(d.name()).to_string();
                let share = Share { server: nas_host.clone(), path: d.path.clone(), name, read_only: how == 1 };
                if let Some(why) = share.problem() {
                    p.problem = why.into();
                }
                p.on.push((s.target.clone(), mount.map(|m| m.target.clone()), share));
            }
        }
        match shares::changes(r, d, &wish) {
            Ok(c) => {
                p.changes = c;
                // (the network may be let in by the share already, and not by the files)
                if !p.on.is_empty() && !p.changes.iter().any(|c| matches!(c, Change::Grant { .. } | Change::GrantAll { .. })) {
                    p.changes.extend(wish.grant(d));
                }
            }
            Err(why) => p.problem = why.into(),
        }
        match self.rights_of(e, d) {
            Ok(Some(c)) => {
                // (it gives the servers what they need, too)
                p.changes.retain(|c| !matches!(c, Change::Grant { .. }));
                p.changes.push(c);
            }
            Ok(None) => {}
            Err(why) => p.problem = why,
        }
        if self.people.is_busy() && !p.is_empty() {
            p.problem = "Permissions are being changed now. Wait until that is done.".into();
        }
        if self.settings.open_change.is_some() && self.nas.apply.is_none() {
            p.problem = "A change before this one was interrupted. Go back to the list, and press Put Back or Leave It there first.".into();
        }
        p
    }

    /// Hosts that are let in by name.
    fn lets_in(e: &Edit, host: &str) -> i32 {
        let is = |all: &[String]| all.iter().any(|h| h.eq_ignore_ascii_case(host));
        if !e.base.nfs || e.base.all != Level::None { 0 } else if is(&e.base.writers) { 2 } else { is(&e.base.readers) as i32 }
    }

    /// Every server for a dataset, with what it may do, and whether its page lists it.
    fn server_rows(&self, e: &Edit, d: &Dataset) -> Vec<(WhoRow, bool)> {
        let mut out: Vec<(WhoRow, bool)> = self
            .servers()
            .iter()
            .map(|s| {
                let c = self.care.get(&s.target);
                let now = self.has(&e.nas, &e.base, &d.path, &s.target);
                let let_in = Self::lets_in(e, s.target.split('@').nth(1).unwrap_or_default());
                let picked = e.servers.get(&s.target).copied();
                let details = match c.and_then(|c| c.report()) {
                    _ if picked.is_some_and(|h| h > 0) && now == 0 => "Gets it when you press Save".into(),
                    Some(_) if let_in > 0 && now == 0 => "Allowed to use it, but it does not mount it".into(),
                    Some(_) if now > 0 => format!("{}. Mounted", s.place),
                    Some(_) => s.place.clone(),
                    None if c.is_some_and(|c| c.is_busy()) => "Checking what it mounts\u{2026}".into(),
                    None => "Not checked, so Crawlspace does not know what it mounts".into(),
                };
                let level = picked.unwrap_or(now.max(let_in));
                (WhoRow { key: s.target.as_str().into(), name: s.name.as_str().into(), details: details.into(), kind: 2, level, by: Default::default() }, picked.is_some() || now > 0 || let_in > 0)
            })
            .collect();
        out.extend(self.others(e).into_iter().map(|(h, how, line)| {
            let listed = how > 0 || e.servers.contains_key(&h);
            (WhoRow { key: h.as_str().into(), name: h.into(), details: line.into(), kind: 2, level: how, by: Default::default() }, listed)
        }));
        out
    }

    /// Everybody for a dataset, with the level that is picked.
    fn levels(&self, e: &Edit, path: &str) -> Vec<(Who, String, Level)> {
        let mut all = self.people.all.get(&e.nas).map(|r| r.people(path)).unwrap_or_default();
        all.iter_mut().for_each(|p| p.2 = e.people.get(&p.1).copied().unwrap_or(p.2));
        all
    }

    /// What each has now in several datasets, such as "Read only in videos".
    fn spread(names: &[(String, i32)], total: usize) -> String {
        let one = |how: i32, what: &str| {
            let all: Vec<String> = names.iter().filter(|n| n.1 == how).map(|n| n.0.clone()).collect();
            match all.len() {
                0 => None,
                n if n == total => Some(format!("{what} in all {total}")),
                _ => Some(format!("{what} in {}", listed(&all))),
            }
        };
        let text = [one(2, "read and change"), one(1, "read only")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let mut c = text.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    }

    fn added(&self) -> &'static str {
        let reset = self.main.as_ref().is_some_and(|w| w.global::<Shares>().get_straight());
        if reset { "Added now. Gets it in all of them when you press Reset" } else { "Added now. Gets it when you press Save" }
    }

    /// The people of the page and those that can be added to it.
    fn people_rows(&self) -> (Vec<WhoRow>, Vec<PickRow>) {
        let all = &self.people.all;
        let Some(m) = &self.nas.many else {
            let Some((e, (_, d))) = self.nas.edits.first().and_then(|e| Some((e, self.dataset(&e.nas, &e.id)?))) else { return Default::default() };
            let levels = self.levels(e, &d.path);
            return view::who(all, &e.nas, &d.path, &levels, |n, l| l != Level::None || e.people.contains_key(n));
        };
        // (by name; a group comes before the people)
        let mut found: BTreeMap<(bool, usize, String), Vec<(String, i32)>> = BTreeMap::new();
        for e in &self.nas.edits {
            let Some((r, (_, d))) = all.get(&e.nas).zip(self.dataset(&e.nas, &e.id)) else { continue };
            for (i, (who, name, now)) in r.people(&d.path).into_iter().enumerate() {
                found.entry((matches!(who, Who::Person(_)), if name == accounts::EVERY_SMB || name == accounts::EVERYBODY { i } else { 0 }, name)).or_default().push((self.called(&e.nas, &e.id), now as i32));
            }
        }
        let members = view::members(all);
        let (mut rows, mut adds) = (vec![], vec![]);
        for ((person, _, name), each) in found {
            let has: Vec<(String, i32)> = each.into_iter().filter(|e| e.1 > 0).collect();
            let kind = !person as i32;
            if has.is_empty() && !m.people.contains_key(&name) {
                adds.push(PickRow { key: name.as_str().into(), head: Default::default(), details: members(&name).into(), name: name.into(), kind, on: false });
            } else {
                let details = if has.is_empty() { self.added().into() } else { Self::spread(&has, self.nas.edits.len()) };
                rows.push(WhoRow { key: name.as_str().into(), details: details.into(), kind, level: m.people.get(&name).map_or(0, |l| *l as i32 + 1), name: name.into(), by: Default::default() });
            }
        }
        view::heads(&mut adds);
        (rows, adds)
    }

    /// The same for the servers.
    fn mount_rows(&self) -> (Vec<WhoRow>, Vec<PickRow>) {
        let pick = |r: WhoRow| PickRow { key: r.key, head: Default::default(), name: r.name, details: r.details, kind: 2, on: false };
        let edits: Vec<(&Edit, &Dataset)> = self.nas.edits.iter().filter_map(|e| Some((e, self.dataset(&e.nas, &e.id)?.1))).collect();
        let Some(m) = &self.nas.many else {
            let Some((e, d)) = edits.first() else { return Default::default() };
            let (on, off): (Vec<_>, Vec<_>) = self.server_rows(e, d).into_iter().partition(|r| r.1);
            return (on.into_iter().map(|r| r.0).collect(), off.into_iter().map(|r| pick(r.0)).collect());
        };
        let (mut rows, mut adds) = (vec![], vec![]);
        for s in self.servers() {
            let has: Vec<(String, i32)> = edits.iter().map(|(e, d)| (self.called(&e.nas, &e.id), self.has(&e.nas, &e.base, &d.path, &s.target).max(Self::lets_in(e, s.target.split('@').nth(1).unwrap_or_default())))).filter(|h| h.1 > 0).collect();
            let known = self.care.get(&s.target).and_then(|c| c.report()).is_some();
            let row = WhoRow { key: s.target.as_str().into(), name: s.name.as_str().into(), details: if known { s.place.as_str() } else { "Not checked, so Crawlspace does not know what it mounts" }.into(), kind: 2, level: m.servers.get(&s.target).map_or(0, |h| h + 1), by: Default::default() };
            if has.is_empty() && !m.servers.contains_key(&s.target) {
                adds.push(pick(row));
            } else {
                let details = if has.is_empty() { "Added now. Gets it when you press Save".into() } else { Self::spread(&has, edits.len()) };
                rows.push(WhoRow { details: details.into(), ..row });
            }
        }
        (rows, adds)
    }

    /// What one plan does, line by line.
    fn lines(&self, e: &Edit) -> Vec<(String, String)> {
        let name = |target: &str| self.servers().into_iter().find(|s| s.target == target).map_or(target.to_string(), |s| s.name);
        let mut rows: Vec<(String, String)> = e.plan.off.iter().map(|(t, at)| (format!("Take It Off {}", name(t)), format!("Out of fstab, and no longer mounted at {at}"))).collect();
        for c in &e.plan.changes {
            match c {
                Change::Rights { path, new } => {
                    let own = self.people.all.get(&e.nas).is_some_and(|r| r.unknown_servers(path)) && new.iter().any(|n| n.2 != Level::Change);
                    let more = if own { ". Servers use this by NFS as their own users, so apps on them can lose access, too" } else { "" };
                    for (_, who, level) in new {
                        rows.push((match level {
                            Level::None => format!("Take Away the Access of {who}"),
                            Level::Read => format!("Let {who} Read It"),
                            Level::Change => format!("Let {who} Read and Change It"),
                        }, format!("Also the files and folders that are there now{more}")));
                    }
                    if e.mend {
                        rows.push(("Open All Folders to the Servers".into(), "What their shares let them do, they can do in each folder then".into()));
                    }
                }
                Change::DropNfs(_) if e.wish.over.is_some() => rows.push((c.text().0, "The files stay, and its servers get in by the new ones. They may wait for a moment".into())),
                c => rows.push(c.text()),
            }
        }
        for (t, at, s) in &e.plan.on {
            rows.push((format!("{} on {}", if at.is_some() { "Mount It Again" } else { "Mount It" }, name(t)), format!("At {}, {}, now and at each start", s.target(), if s.read_only { "read only" } else { "read and change" })));
        }
        rows
    }

    pub(super) fn show_edit(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        let Some(e) = self.nas.edits.first() else {
            g.set_inside(0);
            g.set_touched(false);
            return g.set_opened(SharedString::new());
        };
        let Some((_, d)) = self.dataset(&e.nas, &e.id) else { return };
        let many = self.nas.many.as_ref();
        let names: Vec<String> = self.nas.edits.iter().map(|e| self.called(&e.nas, &e.id)).collect();
        let total = names.len();
        g.set_many(many.is_some());
        g.set_locked(d.locked || d.path.is_empty());
        g.set_working(self.nas.edits.iter().any(|e| self.nas.list.get(&e.nas).is_some_and(|o| o.busy)));
        g.set_touched(if let Some(m) = many { m.smb.is_some() || m.nfs.is_some() || !m.servers.is_empty() || self.picked_people(&m.people) } else { e.is_touched() || self.picked_people(&e.people) });
        let is_on = |all: Vec<bool>| match all.iter().filter(|o| **o).count() {
            0 => format!("Off for all {total}"),
            n if n == total => format!("On for all {total}"),
            _ => format!("On for {}", listed(&names.iter().zip(&all).filter(|n| *n.1).map(|n| n.0.clone()).collect::<Vec<_>>())),
        };
        if many.is_some() {
            g.set_title(format!("{total} Datasets").into());
            g.set_line(format!("{}. What you leave on Don\u{2019}t Change stays as it is in each of them.", listed(&names)).into());
            g.set_smb_text(is_on(self.nas.edits.iter().map(|e| e.base.smb).collect()).into());
            g.set_nfs_text(is_on(self.nas.edits.iter().map(|e| e.base.nfs).collect()).into());
            g.set_nfs(self.nas.edits.iter().any(|e| e.wish.nfs));
        } else {
            g.set_title(d.name().into());
            g.set_line(format!("{} on {}, {}{}", d.id, e.nas, machines::size(d.used), if d.locked { ". Locked" } else { "" }).into());
            let night = self.nas.list.get(&e.nas).and_then(|o| o.reading.as_ref()).and_then(|r| r.nights.iter().find(|n| n.0 == e.id)).map(|n| format!("One each night, for {} days. ", n.1)).unwrap_or_default();
            g.set_older(format!("{night}{}", if d.older > 0 { format!("{} are only in older versions", machines::size(d.older)) } else { "To get back what was deleted or changed".into() }).into());
            let (action, text) = self.backup_of(&e.nas, &e.id);
            let share = self.dataset(&e.nas, &e.id).and_then(|(r, d)| r.smb_of(d)).map(|s| s.name.clone()).unwrap_or_else(|| d.name().into());
            g.set_smb_text(if e.wish.smb { format!(r"\\{}\{share}", e.nas) } else { "Off, so nobody can open it from Windows".into() }.into());
            g.set_nfs_text(match (e.wish.nfs, e.wish.all) {
                (false, _) => "Off, so no server can mount it",
                (_, Level::None) => "Only the servers below can connect",
                _ => "Every server in the network can connect",
            }.into());
            g.set_backup(action.into());
            g.set_backup_text(text.into());
        }
        // people
        let (mut rows, _) = self.people_rows();
        for r in rows.iter_mut().filter(|r| r.level == many.is_some() as i32 && self.nas.shut.contains(&r.key.as_str())) {
            r.details = "Could open it until now. Left out, unless you pick something else".into();
        }
        if let Some(all) = view::renew(&g.get_people(), rows, |a, b| a.key == b.key, |_, r| r) {
            g.set_people(all);
        }
        let known = |e: &Edit| self.dataset(&e.nas, &e.id).is_some_and(|(_, d)| self.people.all.get(&e.nas).is_some_and(|r| r.acls.contains_key(&d.path)));
        let ready = self.nas.edits.iter().all(known);
        let without = self.nas.edits.iter().find(|e| !known(e));
        g.set_people_ready(ready);
        g.set_people_hint(match without {
            Some(e) if self.people.is_reading(&e.nas) || self.nas.list.get(&e.nas).is_some_and(|o| o.busy) => "Asking the TrueNAS\u{2026}".into(),
            Some(_) => String::new(),
            None if many.is_some() => "Who can open at least one of them from Windows".into(),
            None if !e.wish.smb => "Who can open it once it is shared with people".into(),
            None => "Who can open it from Windows".into(),
        }.into());
        let problem = match without {
            Some(e) => self.people.problems.get(&e.nas).cloned().unwrap_or_default(),
            None if many.is_none() => {
                let r = &self.people.all[&e.nas];
                r.strangers(&d.path).map(|s| format!("Also {s}, which nobody has here. That is left from a deleted account, or came with drives from another TrueNAS. Reset Permissions clears it.")).unwrap_or_default()
            }
            None => String::new(),
        };
        g.set_people_problem(problem.into());
        // servers
        let (rows, _) = self.mount_rows();
        if let Some(all) = view::renew(&g.get_servers(), rows, |a, b| a.key == b.key, |_, r| r) {
            g.set_servers(all);
        }
        g.set_servers_hint(if many.is_some() { "Each is mounted at /mnt, under its own name".to_string() } else { format!("Where it is mounted, at /mnt/{}", d.name()) }.into());
        let about = self.dataset(&e.nas, &e.id).map(|(r, d)| self.about(&e.nas, r, d).trouble).unwrap_or_default();
        g.set_closed(match (many, about.is_empty()) {
            (None, false) if e.mend => "They open when you press Save".into(),
            (None, false) => about.replace(". Open it to solve that", ""),
            _ => String::new(),
        }.into());
        g.set_mending(e.mend);
        g.set_closing(if many.is_some() { String::new() } else { self.closing(e, &d.path) }.into());
        let owner = match &e.wish.owner {
            Some((u, _)) => format!("What they write belongs to {u}"),
            None => "What they write belongs to the user on the server".into(),
        };
        g.set_options_text(format!("{}. {owner}", match e.wish.all {
            Level::None => "Only the servers above can connect",
            Level::Read => "Every server in the network can read it",
            Level::Change => "Every server in the network can read and change it",
        }).into());
        // what comes of it: the same for several datasets is one line
        let mut rows: Vec<(String, Vec<(String, String)>)> = vec![];
        for (e, name) in self.nas.edits.iter().zip(&names) {
            for (title, details) in self.lines(e) {
                match rows.iter_mut().find(|r| r.0 == title) {
                    Some(r) if many.is_some() => r.1.push((name.clone(), details)),
                    _ => rows.push((title, vec![(name.clone(), details)])),
                }
            }
        }
        let rows: Vec<ChangeRow> = rows.into_iter().map(|(title, each)| {
            let mut names: Vec<String> = each.iter().map(|e| e.0.clone()).collect();
            names.dedup();
            let same = each.iter().all(|e| e.1 == each[0].1);
            let of = if names.len() == total { format!("All {total}") } else { listed(&names) };
            let details = if many.is_none() { each[0].1.clone() } else if same { format!("{of}. {}", each[0].1) } else { of };
            ChangeRow { title: title.into(), details: details.into() }
        }).collect();
        if let Some(all) = view::renew(&g.get_changes(), rows, |a, b| a.title == b.title, |_, r| r) {
            g.set_changes(all);
        }
        g.set_message(self.nas.edits.iter().map(|e| e.plan.problem.as_str()).find(|p| !p.is_empty()).unwrap_or_default().into());
        // the reset
        g.set_reset_title(if many.is_some() { listed(&names) } else { d.name().into() }.into());
        let closed = self.closed_after(&names);
        g.set_reset_nobody(accounts::nobody(&closed.iter().map(String::as_str).collect::<Vec<_>>(), total).into());
        let usual = self.usual();
        let differs = usual.iter().any(|(n, l)| match many {
            Some(m) => m.people.get(n) != Some(l),
            None => self.levels(e, &d.path).iter().any(|k| k.1 == *n && k.2 != *l),
        });
        g.set_usual(if differs { accounts::who_can_open(&usual, if many.is_some() { "them" } else { "it" }) } else { String::new() }.into());
        g.set_reset_servers(if !self.nas.edits.iter().any(|e| e.wish.nfs) {
            String::new()
        } else if many.is_some() {
            "They keep what they can do now".into()
        } else {
            let who: Vec<(String, Level)> = self.server_rows(e, d).into_iter().filter(|r| r.1).map(|(r, _)| (r.name.into(), Level::from_index(r.level))).collect();
            let mut text = accounts::who_can(&who);
            if text.is_empty() {
                text = "None has access now".into();
            }
            format!("They keep what they can do now. {text}")
        }.into());
        // about shares that others made
        let offer = if e.wish.over.is_some() || many.is_some() { None } else { self.offer(e) };
        let now = self.dataset(&e.nas, &e.id).map(|(r, d)| shares::who_now(r, d)).unwrap_or_default();
        g.set_can_take_over(matches!(offer, Some(Ok(_))));
        g.set_offer(match offer {
            Some(Ok(_)) => format!("They were not made by Crawlspace. Now: {now}."),
            Some(Err(why)) => format!("Its NFS shares can't be taken over. {why} Now: {now}."),
            None => String::new(),
        }.into());
    }

    fn edited(&mut self) {
        let owners = self.owners();
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        if let Some(m) = &mut self.nas.many {
            let pick = |i: i32| match i { 1 => Some(true), 2 => Some(false), _ => None };
            (m.smb, m.nfs) = (pick(g.get_smb_pick()), pick(g.get_nfs_pick()));
        } else if let Some(e) = self.nas.edits.first_mut() {
            e.wish.network = g.get_network().trim().into();
            e.wish.all = Level::from_index(g.get_all());
            // (by the name, as the list may have changed since it was shown)
            use slint::Model;
            if let Some(name) = g.get_owners().row_data(g.get_owner().max(0) as usize) {
                if let Some(o) = owners.iter().find(|o| name == o.0.as_str()) {
                    e.wish.owner = o.1.clone();
                }
            }
        }
        self.plan_edit();
        self.show_edit();
    }

    /// `how` is a place in the list of levels: for several, the first is that nothing changes.
    fn person_how(&mut self, name: String, how: i32) {
        if let Some(w) = &self.main {
            w.global::<Shares>().set_reset_message(SharedString::new());
        }
        if let Some(m) = &mut self.nas.many {
            match how {
                1.. => m.people.insert(name, Level::from_index(how - 1)),
                _ => m.people.remove(&name),
            };
        } else if let Some((path, nas)) = self.nas.edits.first().and_then(|e| Some((self.dataset(&e.nas, &e.id)?.1.path.clone(), e.nas.clone()))) {
            let now = self.people.all.get(&nas).and_then(|r| r.people(&path).into_iter().find(|p| p.1 == name)).map(|p| p.2);
            let level = Level::from_index(how);
            let e = &mut self.nas.edits[0];
            if now == Some(level) {
                e.people.remove(&name);
            } else {
                e.people.insert(name, level);
            }
        }
        self.plan_edit();
        self.show_edit();
    }

    fn server_how(&mut self, key: String, how: i32) {
        if let Some(m) = &mut self.nas.many {
            match how {
                1.. => m.servers.insert(key, how - 1),
                _ => m.servers.remove(&key),
            };
        } else if let Some(e) = self.nas.edits.first() {
            let Some((_, d)) = self.dataset(&e.nas, &e.id) else { return };
            let named = Self::lets_in(e, key.split('@').next_back().unwrap_or_default());
            let as_before = match key.contains('@') {
                true => named == 0 && self.has(&e.nas, &e.base, &d.path, &key) == how,
                false => named == how,
            };
            let e = &mut self.nas.edits[0];
            if as_before {
                e.servers.remove(&key);
            } else {
                e.servers.insert(key, how);
            }
        }
        self.plan_edit();
        self.show_edit();
    }

    fn start_add(&mut self, what: i32) {
        let rows = if what == 1 { self.people_rows().1 } else { self.mount_rows().1 };
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        g.set_adds(ModelRc::new(VecModel::from(rows)));
        g.set_adds_count(0);
        g.set_add_level(0);
        g.set_adds_to(g.get_inside());
        g.set_inside(what);
    }

    fn add(&mut self) {
        use slint::Model;
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        let (people, how) = (g.get_inside() == 1, g.get_add_level() + 1);
        let keys: Vec<String> = g.get_adds().iter().filter(|a| a.on).map(|a| a.key.into()).collect();
        g.set_adds_count(0);
        g.set_inside(g.get_adds_to());
        g.set_reset_message(SharedString::new());
        for key in keys {
            match &mut self.nas.many {
                Some(m) if people => _ = m.people.insert(key, Level::from_index(how)),
                Some(m) => _ = m.servers.insert(key, how),
                None => {
                    let Some(e) = self.nas.edits.first_mut() else { return };
                    if people {
                        e.people.insert(key, Level::from_index(how));
                    } else {
                        e.servers.insert(key, how);
                    }
                }
            }
        }
        self.plan_edit();
        self.show_edit();
    }

    /// Clean permissions for the open datasets, with the access that is on their pages.
    fn reset(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        let say = |why: String| g.set_reset_message(why.into());
        if self.nas.is_busy() || self.people.is_busy() {
            return say("Something else is being changed now. Wait until that is done.".into());
        }
        let mut each: BTreeMap<String, Vec<Deed>> = BTreeMap::new();
        let (mut paths, mut lost) = (vec![], vec![]);
        for e in &self.nas.edits {
            if e.wish != e.start || !e.servers.is_empty() {
                return say(format!("Press Save on the page of {} first, for the shares and servers that you changed there.", self.called(&e.nas, &e.id)));
            }
            // (what is known can have changed since the page was opened)
            let Some((r, path)) = self.dataset(&e.nas, &e.id).and_then(|(_, d)| Some((self.people.all.get(&e.nas)?, &d.path))).filter(|(r, p)| r.acls.contains_key(*p)) else {
                return say(format!("{} is not there any more, or its TrueNAS does not answer. Nothing was reset.", self.called(&e.nas, &e.id)));
            };
            if r.unknown_servers(path) {
                // (a new list can only name whom the TrueNAS knows)
                lost.push(self.called(&e.nas, &e.id));
            }
            let levels = self.levels(e, path);
            // (they would get nothing there, and nobody would be told)
            if let Some((name, _)) = e.people.iter().find(|(n, l)| **l != Level::None && !levels.iter().any(|k| k.1 == **n)) {
                return say(format!("{} does not have {name} yet. Open {name} on the page Users and Groups and press Save, to have it there too. Nothing was reset.", e.nas));
            }
            let levels = levels.into_iter().map(|(w, _, l)| (w, l)).collect();
            each.entry(e.nas.clone()).or_default().push(Deed::Reset(vec![path.clone()], levels));
            paths.push((e.nas.clone(), path.clone()));
        }
        if !lost.is_empty() {
            return say(format!("Servers would lose {} by NFS, as the TrueNAS does not know their users. Open its page first, and press Take Over, or pick Automatic (servers) for Files Belong To under NFS Options.", listed(&lost)));
        }
        // what comes of it, and whom it is for: that is offered the next time
        let names: Vec<String> = self.nas.edits.iter().map(|e| self.called(&e.nas, &e.id)).collect();
        let closed = self.closed_after(&names);
        let whom: Vec<(String, Level)> = match (&self.nas.many, self.nas.edits.first()) {
            (Some(m), _) => m.people.iter().map(|(n, l)| (n.clone(), *l)).collect(),
            (None, Some(e)) => self.dataset(&e.nas, &e.id).map(|(_, d)| self.levels(e, &d.path)).unwrap_or_default().into_iter().map(|(_, n, l)| (n, l)).collect(),
            _ => vec![],
        };
        let whom: Vec<(String, Level)> = whom.into_iter().filter(|w| w.1 != Level::None).collect();
        let what = if names.len() == 1 { "it" } else { "them" };
        let mut said = format!("The permissions of {} are reset.", listed(&names));
        if !whom.is_empty() {
            said += &format!(" {}.", accounts::who_can_open(&whom, what));
        }
        if !closed.is_empty() {
            said += &format!(" Nobody can open {} from Windows yet. Add people on the page of each.", if closed.len() == names.len() { what.to_string() } else { listed(&closed) });
        }
        said += " A snapshot from before is on the TrueNAS.";
        if !whom.is_empty() {
            self.settings.usual = whom.into_iter().map(|(n, l)| (n, l as i32)).collect();
            self.save();
        }
        self.nas.close();
        self.do_deeds(each.into_iter().map(|(on, all)| (on, Deed::Several(all))).collect(), said, paths);
        self.say_nas(&format!("Resetting the permissions of {}. Many files take a while. You can go on working here.", listed(&names)), false);
        self.show_nas();
    }

    // ---- applying

    fn apply(&mut self) {
        self.plan_edit();
        let busy = self.nas.apply.is_some() || self.nas.edits.iter().any(|e| self.nas.list.get(&e.nas).is_none_or(|o| o.busy));
        if busy || self.nas.edits.iter().any(|e| !e.plan.problem.is_empty()) {
            return self.show_edit();
        }
        self.nas.queue = self.nas.edits.drain(..).filter(|e| !e.plan.is_empty()).collect();
        self.nas.many = None;
        self.nas.done.clear();
        for e in &self.nas.queue {
            if let Some(o) = self.nas.list.get_mut(&e.nas) {
                o.busy = true;
            }
        }
        self.say_nas("", false);
        self.begin_next();
        self.show_nas();
    }

    /// Starts on the next one that waits. Each is worked out again, as the one before it changed
    /// something. When none is left, it says how it went.
    fn begin_next(&mut self) {
        while let Some(mut e) = self.nas.queue.pop_front() {
            let name = self.called(&e.nas, &e.id);
            let there = self.dataset(&e.nas, &e.id).map(|(r, d)| (Wish::of(r, d) == e.read, d.path.clone(), r.nfs.clone()));
            e.plan = self.plan_of(&e);
            let (path, seen) = match there {
                Some((true, path, seen)) if e.plan.problem.is_empty() => (path, seen),
                Some((true, ..)) => {
                    self.nas.done.push(Outcome { nas: e.nas, name, problems: vec![e.plan.problem], notes: vec![] });
                    continue;
                }
                _ => {
                    self.nas.done.push(Outcome { nas: e.nas, name, problems: vec!["It was changed elsewhere meanwhile, so nothing was done.".into()], notes: vec![] });
                    continue;
                }
            };
            // (written down first, for when the PC goes off in the middle of it)
            let lines = |(t, at): &(String, String)| Some((t.clone(), at.clone(), crawlspace::core::ubuntu::lines_of(&self.care.get(t)?.report()?.fstab, at)));
            let gone: Vec<_> = e.plan.off.iter().filter_map(lines).collect();
            let before: Vec<_> = seen.iter().filter(|s| s.path.trim_end_matches('/') == path).cloned().collect();
            let nfs = e.plan.changes.iter().any(|c| matches!(c, Change::MakeNfs(_) | Change::SetNfs(_) | Change::DropNfs(_)));
            self.settings.open_change = (nfs || !gone.is_empty()).then(|| OpenChange { nas: e.nas.clone(), path: path.clone(), shares: before, lines: gone.clone() });
            self.save();
            self.nas.apply = Some(Apply { nas: e.nas.clone(), path, name, waiting: e.plan.off.iter().map(|o| o.0.clone()).collect(), changes: e.plan.changes, seen, on: e.plan.on, gone, step: Phase::LettingGo, problems: vec![], notes: vec![], lost: false });
            if e.plan.off.is_empty() {
                return self.apply_changes();
            }
            for (target, at) in e.plan.off {
                self.start_on(&target, Job::Remove(at));
            }
            return;
        }
        let done = std::mem::take(&mut self.nas.done);
        for d in &done {
            if let Some(o) = self.nas.list.get_mut(&d.nas) {
                o.busy = false;
            }
        }
        let (good, bad): (Vec<&Outcome>, Vec<&Outcome>) = done.iter().partition(|d| d.problems.is_empty());
        let mut text = vec![];
        if !good.is_empty() {
            let names: Vec<String> = good.iter().map(|d| d.name.clone()).collect();
            let notes: Vec<String> = good.iter().flat_map(|d| d.notes.clone()).collect();
            text.push(format!("{} {} changed. {}", listed(&names), if names.len() == 1 { "is" } else { "are" }, notes.join(" ")).trim().to_string());
        }
        text.extend(bad.iter().map(|d| format!("{}: {}", d.name, d.problems.join(" "))));
        if !text.is_empty() {
            self.say_nas(&text.join("\n"), !bad.is_empty());
        }
    }

    fn start_on(&mut self, target: &str, job: Job) {
        if let Some((id, vmid)) = self.servers().into_iter().find(|s| s.target == target).map(|s| (s.id, s.vmid)) {
            self.start_job(&id, vmid, job);
        } else {
            self.server_done(target, &Err("It is not running any more.".into()));
        }
    }

    /// A job on an app ended. The change of a share could not begin on that server meanwhile.
    pub fn server_was_busy(&mut self, target: &str) {
        if self.nas.apply.as_ref().is_some_and(|a| a.waiting.iter().any(|t| t == target)) {
            self.server_done(target, &Err("It was busy with one of its apps. Try again.".into()));
        }
    }

    /// Called for every job that ends on a server.
    pub fn server_done(&mut self, target: &str, done: &Result<(), String>) {
        let name = self.servers().into_iter().find(|s| s.target == target).map_or(target.to_string(), |s| s.name);
        let note = self.care.get(target).and_then(|c| c.report()).map(|r| r.note.clone()).filter(|n| !n.is_empty());
        let Some(a) = self.nas.apply.as_mut().filter(|a| a.waiting.iter().any(|t| t == target)) else {
            // what it mounts can be known now
            self.look_up_places();
            self.plan_edit();
            return self.show_nas();
        };
        a.waiting.retain(|t| t != target);
        if let Some(note) = note {
            a.notes.push(format!("{name}: {note}"));
        }
        if let Err(why) = done {
            a.problems.push(format!("{name}: {why}"));
            if a.step == Phase::LettingGo {
                // (it still has it)
                a.gone.retain(|g| g.0 != target);
            }
            a.lost |= a.step == Phase::PuttingBack;
        }
        if !a.waiting.is_empty() {
            return;
        }
        match a.step {
            Phase::LettingGo if a.problems.is_empty() => self.apply_changes(),
            Phase::LettingGo => self.mount_again(),
            _ => self.applied(),
        }
    }

    /// The change did not work, so the servers that let go of the share get it back.
    fn mount_again(&mut self) {
        let Some(a) = &mut self.nas.apply else { return };
        a.step = Phase::PuttingBack;
        let gone = std::mem::take(&mut a.gone);
        if gone.is_empty() {
            return self.applied();
        }
        a.waiting = gone.iter().map(|g| g.0.clone()).collect();
        for (target, at, lines) in gone {
            self.start_on(&target, Job::PutBack(at, lines));
        }
    }

    /// Undoes a change that was interrupted: first the NFS shares, then what servers let go of.
    fn put_back(&mut self) {
        let Some(c) = self.settings.open_change.clone().filter(|_| self.nas.apply.is_none()) else { return };
        let Some(o) = self.nas.list.get_mut(&c.nas).filter(|o| !o.busy) else { return self.say_nas(&format!("{} is not connected or busy. Try again in a moment.", c.nas), true) };
        o.busy = true;
        self.nas.apply = Some(Apply { nas: c.nas.clone(), path: c.path.clone(), name: String::new(), waiting: vec![], changes: vec![], seen: vec![], on: vec![], gone: c.lines, step: Phase::PuttingBack, problems: vec![], notes: vec![], lost: false });
        let (client, demo) = (o.client.clone(), self.demo);
        self.rt.spawn(async move {
            let (done, r) = if demo { (Ok(()), None) } else { client.put_back(&c.path, &c.shares).await };
            push(Cmd::Nas(Done::Changed(c.nas, done, r.map(Box::new), What::Undone)));
        });
        self.show_nas();
    }

    fn apply_changes(&mut self) {
        let Some(a) = &self.nas.apply else { return };
        if a.changes.is_empty() {
            return self.apply_mounts();
        }
        let (nas, mut changes) = (a.nas.clone(), a.changes.clone());
        let number = shares::servers_number(self.nas.list.values().filter_map(|o| o.reading.as_ref()));
        changes.iter_mut().for_each(|c| if let Change::MakeUser(n) = c { *n = number });
        let Some(one) = self.nas.list.get_mut(&nas) else { return };
        if self.demo {
            let mut r = one.reading.clone().unwrap_or_default();
            changes.iter().for_each(|c| shares::made_up(&mut r, c));
            if let Some(all) = self.people.all.get_mut(&nas) {
                for c in &changes {
                    if let Change::Rights { path, new } = c {
                        made_up(all, &Deed::Rights(path.clone(), new.iter().map(|(w, _, l)| (*w, *l)).collect()));
                    }
                }
            }
            slint::Timer::single_shot(Duration::from_millis(800), move || push(Cmd::Nas(Done::Changed(nas, Ok(()), Some(Box::new(r)), What::Shares))));
            return;
        }
        let (client, seen) = (one.client.clone(), a.seen.clone());
        self.rt.spawn(async move {
            let (done, r) = client.change(&changes, &seen).await;
            push(Cmd::Nas(Done::Changed(nas, done, r.map(Box::new), What::Shares)));
        });
    }

    fn apply_mounts(&mut self) {
        let Some(a) = &mut self.nas.apply else { return };
        a.step = Phase::Mounting;
        let on = std::mem::take(&mut a.on);
        if on.is_empty() {
            return self.applied();
        }
        a.waiting = on.iter().map(|o| o.0.clone()).collect();
        for (target, at, share) in on {
            // (a line that is there is changed in one step, and comes back if that fails)
            self.start_on(&target, match at {
                Some(at) => Job::Replace(at, share, false),
                None => Job::Add(share),
            });
        }
    }

    fn applied(&mut self) {
        let Some(a) = self.nas.apply.take() else { return };
        if !a.lost {
            self.settings.open_change = None;
            self.save();
        }
        self.read_rights(&a.nas);
        if a.name.is_empty() {
            // (one that was interrupted is undone)
            if let Some(o) = self.nas.list.get_mut(&a.nas) {
                o.busy = false;
            }
            if a.problems.is_empty() {
                self.say_nas(&format!("The shares of {} are as they were before.", a.path), false);
            } else {
                self.say_nas(&a.problems.join("\n"), true);
            }
            return self.show_nas();
        }
        self.record(crawlspace::core::history::About::Access, format!("Changed {} on {}", a.name, super::watch::short(&a.nas)), a.problems.join(" "), !a.problems.is_empty());
        self.nas.done.push(Outcome { nas: a.nas, name: a.name, problems: a.problems, notes: a.notes });
        if a.lost {
            for e in std::mem::take(&mut self.nas.queue) {
                let name = self.called(&e.nas, &e.id);
                self.nas.done.push(Outcome { nas: e.nas, name, problems: vec!["Not changed, because of that.".into()], notes: vec![] });
            }
        }
        self.begin_next();
        self.show_nas();
    }

    // ---- what comes back

    pub fn on_nas(&mut self, d: Done) {
        match d {
            Done::Places(all) => {
                self.nas.places.extend(all);
                self.plan_edit();
                self.show_nas();
            }
            Done::Found(all) => {
                let Some(w) = &self.main else { return };
                let g = w.global::<Shares>();
                let good: Vec<&(String, String, bool)> = all.iter().filter(|f| f.2).collect();
                if let ([one], true) = (&good[..], g.get_address().is_empty()) {
                    g.set_address(one.0.as_str().into());
                }
                g.set_found_text(if all.is_empty() { "No machine or UniFi entry looks like a TrueNAS, so type its DNS name." } else { "These look like a TrueNAS by their names. Nothing is sent to one before you press Save and Connect." }.into());
                g.set_found(ModelRc::new(VecModel::from(all.into_iter().map(|(a, d, good)| FoundRow { address: a.into(), details: d.into(), good }).collect::<Vec<_>>())));
            }
            Done::Connected(address, user, before, r) => {
                let Some(w) = &self.main else { return };
                let g = w.global::<Shares>();
                g.set_connecting(false);
                let r = r.and_then(|b| {
                    let (key, ours, fingerprint, reading) = *b;
                    let key_enc = sys::protect(&key).map_err(|e| {
                        log::error!("key of the TrueNAS not encrypted: {e}");
                        "Windows could not encrypt the key, so it was not saved.".to_string()
                    })?;
                    Ok((Truenas { address: address.clone(), user, key_enc, key_ours: ours, fingerprint }, reading))
                });
                match r {
                    Err(why) => g.set_connect_message(why.into()),
                    Ok((t, reading)) => {
                        g.set_password(SharedString::new());
                        g.set_address(SharedString::new());
                        g.set_connect_message(SharedString::new());
                        if matches!(w.get_c_form(), 3 | 4) && g.get_editing() == before.as_str() {
                            w.set_c_form(0);
                        }
                        log::info!("TrueNAS {} connected, {} datasets", reading.version, reading.datasets.len());
                        self.forget_nas(&before);
                        self.settings.truenas.retain(|o| o.address != address);
                        self.settings.truenas.push(t);
                        self.save();
                        self.connect_nas();
                    }
                }
            }
            Done::Read(address, r) => {
                let Some(o) = self.nas.list.get_mut(&address) else { return };
                o.busy = false;
                let good = r.is_ok();
                match r {
                    Ok(r) => {
                        o.reading = Some(*r);
                        o.problem.clear();
                        let seen = o.pins.lock().unwrap().pinned.get(host_of(&address)).cloned();
                        if let (Some(fp), Some(t)) = (seen, self.settings.truenas.iter_mut().find(|t| t.address == address)) {
                            if t.fingerprint != fp {
                                t.fingerprint = fp;
                                self.save();
                            }
                        }
                    }
                    Err(why) => {
                        log::warn!("TrueNAS: {why}");
                        o.problem = why.clone();
                        self.people.lost(&address, why);
                    }
                }
                if good && self.main.as_ref().is_some_and(|w| matches!(w.get_page(), 7 | 8)) {
                    self.read_rights(&address);
                }
                self.renew_edit();
                self.show_people();
                self.show_nas();
                self.warn("");
                self.show_sheets();
            }
            Done::Changed(address, done, r, what) => {
                if let Some(o) = self.nas.list.get_mut(&address) {
                    o.reading = r.map(|r| *r).or(o.reading.take());
                    o.busy = false;
                }
                let why = done.as_ref().err().cloned().unwrap_or_default();
                match what {
                    What::Shares | What::Undone => {
                        if let Some(o) = self.nas.list.get_mut(&address) {
                            o.busy = true;
                        }
                        if let (What::Undone, Some(a)) = (&what, &mut self.nas.apply) {
                            if !why.is_empty() {
                                a.problems.push(why);
                                a.lost = true;
                            }
                            return self.mount_again();
                        }
                        if done.is_ok() {
                            return self.apply_mounts();
                        }
                        if let Some(a) = &mut self.nas.apply {
                            a.lost = why.contains("could not be put back");
                            a.problems.push(why);
                        }
                        return self.mount_again();
                    }
                    What::Copy(text, ends) => {
                        self.copy_done(done.as_ref().err().map(String::as_str), &text, ends);
                    }
                    What::Ssh if done.is_ok() => self.say_nas("SSH is on, now and at each start of the TrueNAS, and this PC's key opens it. sudo there still asks for the password.", false),
                    What::Ssh => self.say_nas(&why, true),
                    What::Dataset => {
                        if let Some(w) = &self.main {
                            let g = w.global::<Shares>();
                            g.set_new_message(why.into());
                            if done.is_ok() {
                                g.set_new_on(SharedString::new());
                                g.set_new_name(SharedString::new());
                            }
                        }
                    }
                }
                self.show_nas();
            }
        }
    }

    /// The open dataset, after something else was read: what the user picked stays.
    pub(super) fn renew_edit(&mut self) {
        let now = |e: &Edit| self.dataset(&e.nas, &e.id).is_some_and(|(r, d)| Wish::of(r, d) == e.read);
        if self.nas.edits.iter().all(now) {
            self.plan_edit();
        } else {
            // (it was changed elsewhere meanwhile)
            self.nas.close();
            self.say_nas("That was changed elsewhere meanwhile, so the page was closed. Nothing of it was saved.", true);
        }
    }

    pub fn on_nas_click(&mut self, c: Click) {
        match c {
            Click::Open(nas, id) => self.open_datasets(vec![(nas, id)], false),
            Click::Quick(nas, id, what) => match what.as_str() {
                "Older" => self.open_sheet(sheets::At::Older(nas, id)),
                _ => self.on_copy_click(copies::Click::BackUp(nas, vec![id])),
            },
            Click::Smb(on) => {
                if let Some(e) = self.nas.edits.first_mut() {
                    e.wish.smb = on;
                }
                self.fill_edit();
            }
            Click::Nfs(on) => {
                if let Some(e) = self.nas.edits.first_mut() {
                    e.wish.nfs = on;
                }
                self.fill_edit();
            }
            Click::Person(name, how) => self.person_how(name, how),
            Click::Mend => {
                if let Some(e) = self.nas.edits.first_mut() {
                    e.mend = true;
                }
                self.plan_edit();
                self.show_edit();
            }
            Click::StartAdd(what) => self.start_add(what),
            Click::PickAdd(i, on) => {
                if let Some(w) = &self.main {
                    let g = w.global::<Shares>();
                    g.set_adds_count(view::pick(&g.get_adds(), i, on));
                }
            }
            Click::Add => self.add(),
            Click::UseUsual => self.use_usual(),
            Click::StartReset(on) => self.start_reset(on),
            Click::Reset => self.reset(),
            Click::Select(on) => {
                self.nas.picked = on.then(BTreeSet::new);
                self.show_nas();
            }
            Click::SelectAll => {
                self.nas.picked = Some(self.pickable());
                self.show_nas();
            }
            Click::PickAll(nas, on) => {
                let all = self.pickable().into_iter().filter(|one| one.0 == nas).collect();
                self.pick_these(all, on);
            }
            Click::PickGroup(title, on) => {
                use slint::Model;
                let rows = self.main.as_ref().and_then(|w| w.global::<Shares>().get_groups().iter().find(|g| g.title == title.as_str())).map(|g| g.datasets);
                self.pick_these(keys(rows.iter().flat_map(Model::iter)), on);
            }
            Click::Pick(nas, id, on) => {
                if let Some(p) = &mut self.nas.picked {
                    if on { p.insert((nas, id)) } else { p.remove(&(nas, id)) };
                }
                self.show_nas();
            }
            Click::Bulk(what) => self.bulk(&what),
            Click::BackUp => {
                if let Some(e) = self.nas.edits.first() {
                    let (nas, id) = (e.nas.clone(), e.id.clone());
                    self.on_copy_click(super::copies::Click::BackUp(nas, vec![id]));
                }
            }
            Click::Edited => self.edited(),
            Click::PutBack => self.put_back(),
            Click::LeaveIt => {
                self.settings.open_change = None;
                self.save();
                self.show_nas();
            }
            Click::Server(key, how) => self.server_how(key, how),
            Click::TakeOver => self.take_over(),
            Click::Copy(c) => self.on_copy_click(c),
            Click::Apply => self.apply(),
            Click::Cancel => {
                self.nas.close();
                self.show_edit();
            }
            Click::Refresh => {
                self.read_nas();
                self.check_servers(true);
            }
            Click::CloseNotice => self.say_nas("", false),
            Click::Ssh(address) => self.nas_ssh(address),
            Click::NewDataset(address) => {
                let (Some(w), Some(r)) = (&self.main, self.nas.list.get(&address).and_then(|o| o.reading.as_ref())) else { return };
                let g = w.global::<Shares>();
                g.set_parents(view::strings(r.pools.iter().cloned().chain(r.datasets.iter().filter(|d| !d.locked).map(|d| d.id.clone()))));
                g.set_parent(0);
                g.set_kind(0);
                g.set_new_message(SharedString::new());
                g.set_new_on(address.into());
            }
            Click::MakeDataset => self.make_dataset(),
            Click::Connect => self.connect_new(),
            Click::Edit(address) => {
                let Some(w) = &self.main else { return };
                let g = w.global::<Shares>();
                g.set_editing(address.as_str().into());
                g.set_address(address.as_str().into());
                g.set_password(SharedString::new());
                g.set_connect_message(SharedString::new());
                g.set_user(self.nas_user(host_of(&address)).into());
                w.set_c_form(if address.is_empty() { 3 } else { 4 });
                if address.is_empty() {
                    self.look_for_nas();
                }
            }
            Click::Remove(address) => {
                self.forget_nas(&address);
                if !self.demo {
                    // (the next one with this name has a host key of its own)
                    let host = host_of(&address).to_string();
                    self.rt.spawn_blocking(move || sys::WindowsSsh.forget(&host));
                }
                self.save();
                self.show_nas();
            }
        }
    }

    /// Takes one off the list, and Crawlspace's key off the TrueNAS.
    fn forget_nas(&mut self, address: &str) {
        let ours = self.settings.truenas.iter().any(|t| t.address == address && t.key_ours);
        self.settings.forget_nas(address);
        self.people.forget(address);
        self.nas.close();
        if let Some(o) = self.nas.list.remove(address).filter(|_| ours && !self.demo) {
            self.rt.spawn(async move { o.client.drop_key().await });
        }
    }

    fn nas_ssh(&mut self, address: String) {
        let key = sys::public_key().and_then(|k| std::fs::read_to_string(k).ok()).unwrap_or_default();
        let user = self.nas_user(host_of(&address));
        let Some(o) = self.nas.list.get_mut(&address) else { return };
        let Some(r) = &o.reading else { return };
        if r.on.iter().any(|s| s == "ssh") && (self.demo || shares::has_key(&r.keys, &key)) {
            let Some(t) = ssh::target(&user, host_of(&address)).filter(|_| !self.demo) else { return };
            if let Err(e) = sys::powershell(&ssh::open_script(&t, &sys::key_files())) {
                log::error!("PowerShell: {e}");
            }
            return;
        }
        if self.demo {
            let mut r = r.clone();
            r.on.push("ssh".into());
            return push(Cmd::Nas(Done::Changed(address, Ok(()), Some(Box::new(r)), What::Ssh)));
        }
        if key.trim().is_empty() {
            return self.say_nas("This PC has no SSH key yet. Make one under Machines, Standard Setup, SSH Key of This PC first.", true);
        }
        o.busy = true;
        let client = o.client.clone();
        self.rt.spawn(async move {
            let (done, r) = client.set_up_ssh(&key).await;
            push(Cmd::Nas(Done::Changed(address, done, r.map(Box::new), What::Ssh)));
        });
        self.show_nas();
    }

    fn make_dataset(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        use slint::Model;
        let address = g.get_new_on().to_string();
        let name = g.get_new_name().trim().to_string();
        let kind = shares::KINDS[(g.get_kind().max(0) as usize).min(2)].1;
        let (Some(parent), Some(o)) = (g.get_parents().row_data(g.get_parent().max(0) as usize), self.nas.list.get_mut(&address)) else { return };
        let Some(r) = o.reading.as_ref().filter(|_| !o.busy) else { return };
        let problem = shares::dataset_problem(r, &parent, &name);
        g.set_new_message(problem.unwrap_or_default().into());
        if problem.is_some() {
            return;
        }
        let id = format!("{parent}/{name}");
        if self.demo {
            let mut r = r.clone();
            r.datasets.push(Dataset { path: format!("/mnt/{id}"), id, ..Default::default() });
            r.datasets.sort_by(|a, b| a.id.cmp(&b.id));
            return push(Cmd::Nas(Done::Changed(address, Ok(()), Some(Box::new(r)), What::Dataset)));
        }
        o.busy = true;
        let client = o.client.clone();
        self.rt.spawn(async move {
            let (done, r) = client.make_dataset(&id, kind).await;
            push(Cmd::Nas(Done::Changed(address, done, r.map(Box::new), What::Dataset)));
        });
        self.show_nas();
    }

    // ---- connecting

    /// Looks among the machines and in UniFi for names that could be a TrueNAS.
    fn look_for_nas(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        g.set_found(ModelRc::default());
        g.set_found_text("Looking for a TrueNAS…".into());
        g.set_connect_message(SharedString::new());
        if g.get_user().is_empty() {
            g.set_user(shares::ADMIN.into());
        }
        let known: Vec<String> = self.nas.list.keys().map(|a| host_of(a).to_lowercase()).collect();
        let mut all: Vec<(String, String)> = vec![];
        for m in machines::shown(&self.hosts).flat_map(|h| &h.reading.machines).filter(|m| m.is_nas()) {
            all.push(match m.address() {
                Some(a) => (a.to_lowercase(), format!("{}, {}", m.name, m.place())),
                None if !m.running => (String::new(), format!("{}, {}, is off", m.name, m.place())),
                None => (String::new(), format!("{}, {}. Give it one on its page under Machines, with Network", m.name, m.place())),
            });
        }
        if self.demo {
            return push(Cmd::Nas(Done::Found(vec![("nas-3.home.arpa".into(), "nas-3, in UniFi".into(), true)])));
        }
        let unifi = self.unifi_now.lock().unwrap().clone();
        self.rt.spawn(async move {
            if let Some(u) = unifi {
                for f in u.named().await.unwrap_or_default() {
                    let looks = [&f.name, &f.dns].iter().any(|n| n.to_lowercase().contains("nas"));
                    let dns = f.dns.to_lowercase();
                    if looks && !all.iter().any(|(a, _)| *a == dns) {
                        all.push((dns, format!("{}, in UniFi", f.name)));
                    }
                }
            }
            all.retain(|(a, _)| !known.contains(a));
            let asked: Vec<_> = all.iter().map(|(a, _)| tokio::spawn({ let a = a.clone(); async move { !a.is_empty() && is_there(&a).await } })).collect();
            let mut found = vec![];
            for ((a, d), good) in all.into_iter().zip(asked) {
                found.push((a, d, good.await.unwrap_or(false)));
            }
            found.sort_by_key(|(a, _, good)| (!good, a.is_empty()));
            push(Cmd::Nas(Done::Found(found)));
        });
    }

    fn connect_new(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        let address = match clean_address(&g.get_address()) {
            Ok(a) => a,
            Err(why) => return g.set_connect_message(why.replace("pve1.lan", "truenas.lan").into()),
        };
        let user = match g.get_user().trim() {
            "" => shares::ADMIN.to_string(),
            u => u.to_string(),
        };
        let typed = g.get_password().to_string();
        let why = if self.demo {
            "This is the demo. Start Crawlspace without --demo to connect your TrueNAS."
        } else if self.nas.list.contains_key(&address) && g.get_editing() != address.as_str() {
            "This one is connected already."
        } else if typed.trim().is_empty() {
            "Type the password of this user, or paste an API key."
        } else {
            ""
        };
        g.set_connect_message(why.into());
        if !why.is_empty() {
            return;
        }
        g.set_connecting(true);
        let before = g.get_editing().to_string();
        let name = format!("Crawlspace-{}", hex_of_now());
        self.rt.spawn(async move {
            let work = async {
                let pins: Arc<Mutex<PinState>> = Arc::default();
                let secret = Secret::typed(&typed);
                let ours = matches!(secret, Secret::Password(_));
                let key = Nas::new(&address, &user, secret, pins.clone()).make_key(&name).await?;
                let reading = Nas::new(&address, &user, Secret::Key(key.clone()), pins.clone()).read().await?;
                let fp = pins.lock().unwrap().pinned.get(host_of(&address)).cloned().unwrap_or_default();
                Ok(Box::new((key, ours, fp, reading)))
            };
            let r = work.await;
            push(Cmd::Nas(Done::Connected(address, user, before, r)));
        });
    }

    /// Of those, the ones that a server has not mounted, and whether it may only read them so far.
    pub fn new_shares(&self, target: &str) -> Vec<(crawlspace::core::settings::NasShare, bool)> {
        let host = target.split('@').nth(1).unwrap_or_default();
        let mounts = self.care.get(target).and_then(|c| c.report()).map(|r| &r.mounts[..]).unwrap_or_default();
        let reads = |s: &crawlspace::core::settings::NasShare| {
            let r = self.nas.list.iter().find(|(a, _)| host_of(a).eq_ignore_ascii_case(&s.server)).and_then(|(_, o)| o.reading.as_ref());
            let wish = r.and_then(|r| Some(Wish::of(r, r.datasets.iter().find(|d| d.path == s.path)?)));
            !wish.is_some_and(|w| w.all == Level::Change || w.writers.iter().any(|h| h.eq_ignore_ascii_case(host)))
        };
        self.nas_shares().into_iter().filter(|s| self.mount_of(mounts, &s.server, &s.path).is_none()).map(|s| { let ro = reads(&s); (s, ro) }).collect()
    }

    /// The datasets that a server can mount. One without NFS gets it then, for that server.
    pub fn nas_shares(&self) -> Vec<crawlspace::core::settings::NasShare> {
        let one = |a: &String, r: &Read| r.datasets.iter().filter(|d| !d.locked && !d.path.is_empty()).map(|d| crawlspace::core::settings::NasShare { server: host_of(a).to_lowercase(), path: d.path.clone(), name: d.name().into() }).collect::<Vec<_>>();
        self.nas.list.iter().filter_map(|(a, o)| Some(one(a, o.reading.as_ref()?))).flatten().collect()
    }
}

fn hex_of_now() -> String {
    format!("{:04x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() & 0xffff))
}
