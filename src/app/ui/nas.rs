//! The TrueNAS servers: connecting one, and the page of the shares with the servers that mount
//! them.

use super::*;
use crate::{ChangeRow, FoundRow, MountRow, Shares};
use crawlspace::core::nas::{self as shares, Change, Dataset, Reading as Read, Wish};
use crawlspace::core::rights::Level;
use crawlspace::core::settings::{OpenChange, Truenas};
use crawlspace::core::ubuntu::{Mount, Share};
use crawlspace::net::nas::{is_there, Nas, Secret};
use crawlspace::net::ubuntu::Job;
use std::collections::BTreeMap;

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
    edit: Option<Edit>,
    apply: Option<Apply>,
    /// Setting up or changing a copy, which is work on two of them.
    pub(super) copying: bool,
    /// The addresses of the names that servers and TrueNAS go by.
    places: BTreeMap<String, Vec<String>>,
}

impl All {
    /// A dataset is open.
    pub fn is_open(&self) -> bool {
        self.edit.is_some()
    }

    pub fn close(&mut self) {
        self.edit = None;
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
        let busy = self.is_busy() || self.edit.is_some();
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
    wish: Wish,
    /// By user@host, or by the host alone for one that Crawlspace does not look after: 0 not
    /// mounted, 1 read only, 2 read and change.
    servers: BTreeMap<String, i32>,
    plan: Plan,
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

struct Apply {
    nas: String,
    path: String,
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
    Smb(String, String, bool),
    Nfs(String, String, bool),
    Edited,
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

pub fn wire(w: &MainWindow) {
    let g = w.global::<Shares>();
    let send = |c| click(super::Click::Nas(c));
    g.on_open(move |n, d| send(Click::Open(n.into(), d.into())));
    g.on_switch_smb(move |n, d, on| send(Click::Smb(n.into(), d.into(), on)));
    g.on_switch_nfs(move |n, d, on| send(Click::Nfs(n.into(), d.into(), on)));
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
    fn mount_of<'a>(&self, mounts: &'a [Mount], nas: &str, path: &str) -> Option<&'a Mount> {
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
        let Some(mut wish) = self.nas.edit.as_ref().filter(|e| e.wish.over.is_none()).and_then(|e| self.offer(e)?.ok()) else { return };
        let Some(e) = &mut self.nas.edit else { return };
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
                task: Some(crawlspace::core::copies::Task { id: 1, source: "tank/archive".into(), host: "truenas.home.arpa".into(), days: 30, hour: 2, went: crawlspace::core::copies::Went::Good, at: Some(chrono::Local::now().timestamp_millis() - 3_600_000), why: String::new(), whole: true }),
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
                let r = client.read().await.map(Box::new);
                push(Cmd::Nas(Done::Read(address, r)));
            });
        }
        self.show_nas();
    }

    /// The user to sign in with by SSH.
    pub fn nas_user(&self, address: &str) -> String {
        self.settings.truenas.iter().find(|t| host_of(&t.address).eq_ignore_ascii_case(address)).map_or(shares::ADMIN.into(), |t| t.user.clone())
    }

    pub fn show_nas(&self) {
        let Some(w) = self.main.as_ref().filter(|w| matches!(w.get_page(), 2 | 7)) else { return };
        let key = sys::public_key().and_then(|k| std::fs::read_to_string(k).ok()).unwrap_or_default();
        let rows = self
            .nas
            .list
            .iter()
            .map(|(address, o)| {
                let mounted = |d: &Dataset| self.care.values().filter_map(|c| c.report()).filter(|r| self.mount_of(&r.mounts, address, &d.path).is_some()).count();
                let ready = o.reading.as_ref().map(|r| r.on.iter().any(|s| s == "ssh") && (self.demo || shares::has_key(&r.keys, &key)));
                let row = view::nas_row(address, o.reading.as_ref(), &o.problem, o.busy, mounted);
                let row = self.with_backups(address, row);
                crate::NasRow { ssh: match ready { Some(true) => "Open SSH", Some(false) => "Set Up SSH", None => "" }.into(), ..row }
            })
            .collect();
        view::nas(&w.global::<Shares>(), rows);
        let open = self.settings.open_change.as_ref().filter(|_| self.nas.apply.is_none());
        w.global::<Shares>().set_interrupted(open.map(|c| {
            let who = if c.lines.is_empty() { String::new() } else { format!(", and {} its mount", c.lines.iter().map(|l| self.servers().into_iter().find(|s| s.target == l.0).map_or(l.0.clone(), |s| s.name)).collect::<Vec<_>>().join(" and ")) };
            format!("The last change of {} on {} was not finished. Put Back gives it the NFS shares from before{who}.", c.path, c.nas)
        }).unwrap_or_default().into());
        self.show_edit();
        self.show_copy();
    }

    pub(super) fn say_nas(&self, text: &str, bad: bool) {
        if let Some(w) = &self.main {
            w.global::<Shares>().set_notice(text.into());
            w.global::<Shares>().set_notice_bad(bad);
        }
    }

    // ---- the open dataset

    fn dataset(&self, nas: &str, id: &str) -> Option<(&Read, &Dataset)> {
        let r = self.nas.list.get(nas)?.reading.as_ref()?;
        Some((r, r.datasets.iter().find(|d| d.id == id)?))
    }

    fn open_dataset(&mut self, nas: String, id: String) {
        if self.nas.edit.as_ref().is_some_and(|e| e.nas == nas && e.id == id) {
            return;
        }
        let Some((r, d)) = self.dataset(&nas, &id) else { return };
        let base = Wish::of(r, d);
        let mut wish = base.clone();
        if !base.nfs {
            // like the other shares on it
            wish.owner = r.nfs.iter().rev().find_map(|s| Some((s.mapall_user.clone().filter(|u| !u.is_empty())?, s.mapall_group.clone().unwrap_or_default()))).or_else(|| Some((shares::SERVERS.into(), shares::SERVERS.into())));
        }
        // (for when it is opened to all)
        if base.all == Level::None && (!base.nfs || r.access(d).is_some()) {
            wish.network = self.usual_network(r);
        }
        self.nas.edit = Some(Edit { nas, id, read: base.clone(), base, wish, servers: BTreeMap::new(), plan: Plan::default() });
        self.look_up_places();
        self.fill_edit();
        self.check_servers(false);
    }

    /// Puts what was picked into the text boxes and lists.
    fn fill_edit(&mut self) {
        self.plan_edit();
        let (Some(w), Some(e)) = (&self.main, &self.nas.edit) else { return };
        let g = w.global::<Shares>();
        let owners = self.owners();
        g.set_owner(owners.iter().position(|(_, o)| o.as_ref().map(|o| &o.0) == e.wish.owner.as_ref().map(|o| &o.0)).unwrap_or(0) as i32);
        g.set_owners(view::strings(owners.into_iter().map(|o| o.0)));
        g.set_network(e.wish.network.as_str().into());
        g.set_new_network(e.base.all == Level::None || e.wish.over.as_ref().is_some_and(|o| o.networks.is_empty()));
        g.set_all(e.wish.all as i32);
        g.set_smb(e.wish.smb);
        g.set_nfs(e.wish.nfs);
        g.set_opened(format!("{}/{}", e.nas, e.id).into());
        self.show_edit();
    }

    /// The users that files can belong to, with their groups. Nothing has to be picked: the first
    /// is made when it is needed.
    fn owners(&self) -> Vec<(String, Option<(String, String)>)> {
        let Some(e) = &self.nas.edit else { return vec![] };
        let mut all: Vec<(String, String)> = self.nas.list.get(&e.nas).and_then(|o| o.reading.as_ref()).into_iter().flat_map(|r| &r.people).map(|p| (p.name.clone(), p.group.clone())).filter(|p| ![shares::SERVERS, shares::ADMIN, "root", "apps"].contains(&p.0.as_str())).collect();
        all.extend(e.base.owner.clone().filter(|(u, _)| u != shares::SERVERS && !all.iter().any(|a| a.0 == *u)));
        let first = [("Automatic (servers)".to_string(), Some((shares::SERVERS.into(), shares::SERVERS.into()))), ("The User on the Server".to_string(), None)];
        first.into_iter().chain(all.into_iter().map(|o| (o.0.clone(), Some(o)))).collect()
    }

    /// How a server has it now: 0 not mounted, 1 read only, 2 read and change.
    fn has(&self, e: &Edit, path: &str, target: &str) -> i32 {
        let host = target.split('@').nth(1).unwrap_or_default();
        let mount = self.care.get(target).and_then(|c| c.report()).and_then(|r| self.mount_of(&r.mounts, &e.nas, path));
        match mount {
            None => 0,
            Some(m) if !m.read_only && (e.base.all == Level::Change || e.base.writers.iter().any(|w| w.eq_ignore_ascii_case(host))) => 2,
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
        let now: Vec<String> = known.iter().filter(|s| self.has(e, path, &s.target) > 0).map(|s| s.name.clone()).collect();
        let mut text = if now.is_empty() { "None of the servers that Crawlspace checked mounts it now.".to_string() } else { format!("Mounted now on {}. What you pick below for them stays allowed.", names(now)) };
        if !unknown.is_empty() {
            text += &format!(" Not checked: {}. If one of them uses it, pick that below, or it loses it.", names(unknown.into_iter().map(|s| s.name).collect()));
        }
        let strange: Vec<String> = self.others(e).into_iter().filter(|(h, how, _)| *how == 0 && !e.servers.contains_key(h)).map(|o| o.0).collect();
        if !strange.is_empty() {
            text += &format!(" Also connected to this TrueNAS: {}. If it uses this dataset, pick that below, too.", names(strange));
        }
        text
    }

    /// Works out what has to be done.
    fn plan_edit(&mut self) {
        let Some(e) = &self.nas.edit else { return };
        let Some((r, d)) = self.dataset(&e.nas, &e.id) else { return };
        let mut p = Plan::default();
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
            let now = self.has(e, &d.path, &s.target);
            let how = match (wish.nfs, e.base.nfs) {
                (true, _) => e.servers.get(&s.target).copied().unwrap_or(now),
                (false, true) => 0,
                // (a line in fstab for something that is not shared is not touched)
                (false, false) => now,
            };
            let mount = self.care.get(&s.target).and_then(|c| c.report()).and_then(|r| self.mount_of(&r.mounts, &e.nas, &d.path));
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
        if self.settings.open_change.is_some() && self.nas.apply.is_none() {
            p.problem = "A change before this one was interrupted. Go back to the list, and press Put Back or Leave It there first.".into();
        }
        if let Some(e) = &mut self.nas.edit {
            e.plan = p;
        }
    }

    fn show_edit(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Shares>();
        let Some(e) = &self.nas.edit else {
            return g.set_opened(SharedString::new());
        };
        let Some((_, d)) = self.dataset(&e.nas, &e.id) else { return };
        let name = |target: &str| self.servers().into_iter().find(|s| s.target == target).map_or(target.to_string(), |s| s.name);
        let let_in = |host: &str| e.base.nfs && e.base.all == Level::None && e.base.readers.iter().chain(&e.base.writers).any(|h| h.eq_ignore_ascii_case(host));
        let mut servers: Vec<MountRow> = self
            .servers()
            .iter()
            .map(|s| {
                let c = self.care.get(&s.target);
                let details = match c.and_then(|c| c.report()) {
                    Some(_) if let_in(s.target.split('@').nth(1).unwrap_or_default()) && self.has(e, &d.path, &s.target) == 0 => format!("{}. Allowed to use it, but it does not mount it", s.place),
                    Some(_) => s.place.clone(),
                    None if c.is_some_and(|c| c.is_busy()) => "Checking what it mounts…".into(),
                    None => "Not checked, so Crawlspace does not know what it mounts".into(),
                };
                MountRow { key: s.target.as_str().into(), name: s.name.as_str().into(), details: details.into(), how: e.servers.get(&s.target).copied().unwrap_or_else(|| self.has(e, &d.path, &s.target)), other: false }
            })
            .collect();
        servers.extend(self.others(e).into_iter().map(|(h, how, line)| MountRow { key: h.as_str().into(), name: h.into(), details: line.into(), how, other: true }));
        g.set_closing(self.closing(e, &d.path).into());
        let mut rows: Vec<ChangeRow> = vec![];
        for (t, at) in &e.plan.off {
            rows.push(ChangeRow { title: format!("Take It Off {}", name(t)).into(), details: format!("Out of fstab, and no longer mounted at {at}").into() });
        }
        rows.extend(e.plan.changes.iter().map(|c| match c {
            Change::DropNfs(_) if e.wish.over.is_some() => (c.text().0, "The files stay, and its servers get in by the new ones. They may wait for a moment".into()),
            c => c.text(),
        }).map(|(t, d)| ChangeRow { title: t.into(), details: d.into() }));
        for (t, at, s) in &e.plan.on {
            rows.push(ChangeRow { title: format!("{} on {}", if at.is_some() { "Mount It Again" } else { "Mount It" }, name(t)).into(), details: format!("At {}, {}, now and at each start", s.target(), if s.read_only { "read only" } else { "read and change" }).into() });
        }
        if let Some(all) = view::renew(&g.get_servers(), servers, |a, b| a.key == b.key, |_, r| r) {
            g.set_servers(all);
        }
        if let Some(all) = view::renew(&g.get_changes(), rows, |a, b| a.title == b.title, |_, r| r) {
            g.set_changes(all);
        }
        g.set_message(e.plan.problem.as_str().into());
        let offer = if e.wish.over.is_some() { None } else { self.offer(e) };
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
        let (Some(w), Some(e)) = (&self.main, &mut self.nas.edit) else { return };
        let g = w.global::<Shares>();
        e.wish.network = g.get_network().trim().into();
        e.wish.all = Level::from_index(g.get_all());
        // (by the name, as the list may have changed since it was shown)
        use slint::Model;
        if let Some(name) = g.get_owners().row_data(g.get_owner().max(0) as usize) {
            if let Some(o) = owners.iter().find(|o| name == o.0.as_str()) {
                e.wish.owner = o.1.clone();
            }
        }
        self.plan_edit();
        self.show_edit();
    }

    // ---- applying

    fn apply(&mut self) {
        let busy = |a: &All, n: &str| a.apply.is_some() || a.list.get(n).is_some_and(|o| o.busy);
        self.plan_edit();
        let Some(e) = self.nas.edit.as_ref().filter(|e| e.plan.problem.is_empty() && !busy(&self.nas, &e.nas)) else { return self.show_edit() };
        let Some((r, d)) = self.dataset(&e.nas, &e.id) else { return };
        let (path, seen) = (d.path.clone(), r.nfs.clone());
        let e = self.nas.edit.take().unwrap();
        // (written down first, for when the PC goes off in the middle of it)
        let lines = |(t, at): &(String, String)| Some((t.clone(), at.clone(), crawlspace::core::ubuntu::lines_of(&self.care.get(t)?.report()?.fstab, at)));
        let gone: Vec<_> = e.plan.off.iter().filter_map(lines).collect();
        let before: Vec<_> = seen.iter().filter(|s| s.path.trim_end_matches('/') == path).cloned().collect();
        let nfs = e.plan.changes.iter().any(|c| matches!(c, Change::MakeNfs(_) | Change::SetNfs(_) | Change::DropNfs(_)));
        self.settings.open_change = (nfs || !gone.is_empty()).then(|| OpenChange { nas: e.nas.clone(), path: path.clone(), shares: before, lines: gone.clone() });
        self.save();
        self.nas.apply = Some(Apply { nas: e.nas.clone(), path, waiting: e.plan.off.iter().map(|o| o.0.clone()).collect(), changes: e.plan.changes, seen, on: e.plan.on, gone, step: Phase::LettingGo, problems: vec![], notes: vec![], lost: false });
        if let Some(o) = self.nas.list.get_mut(&e.nas) {
            o.busy = true;
        }
        self.say_nas("", false);
        self.show_nas();
        if e.plan.off.is_empty() {
            return self.apply_changes();
        }
        for (target, at) in e.plan.off {
            self.start_on(&target, Job::Remove(at));
        }
    }

    fn start_on(&mut self, target: &str, job: Job) {
        if let Some((id, vmid)) = self.servers().into_iter().find(|s| s.target == target).map(|s| (s.id, s.vmid)) {
            self.start_job(&id, vmid, job);
        } else {
            self.server_done(target, &Err("It is not running any more.".into()));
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
        self.nas.apply = Some(Apply { nas: c.nas.clone(), path: c.path.clone(), waiting: vec![], changes: vec![], seen: vec![], on: vec![], gone: c.lines, step: Phase::PuttingBack, problems: vec![], notes: vec![], lost: false });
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
                Some(at) => Job::Replace(at, share),
                None => Job::Add(share),
            });
        }
    }

    fn applied(&mut self) {
        let Some(a) = self.nas.apply.take() else { return };
        if let Some(o) = self.nas.list.get_mut(&a.nas) {
            o.busy = false;
        }
        let back = a.step == Phase::PuttingBack;
        if !a.lost {
            self.settings.open_change = None;
            self.save();
        }
        if a.problems.is_empty() {
            self.say_nas(&if back { format!("The shares of {} are as they were before.", a.path) } else { format!("The shares of {} are changed. {}", a.path, a.notes.join(" ")).trim().to_string() }, false);
        } else {
            self.say_nas(&a.problems.join("\n"), true);
        }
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
                        o.problem = why;
                    }
                }
                self.renew_edit();
                self.show_nas();
                self.warn("");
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
    fn renew_edit(&mut self) {
        let Some(e) = &self.nas.edit else { return };
        match self.dataset(&e.nas, &e.id).map(|(r, d)| Wish::of(r, d)) {
            Some(now) if now == e.read => self.plan_edit(),
            // (it was changed elsewhere meanwhile)
            _ => self.nas.edit = None,
        }
    }

    pub fn on_nas_click(&mut self, c: Click) {
        match c {
            Click::Open(nas, id) => self.open_dataset(nas, id),
            Click::Smb(nas, id, on) => {
                self.open_dataset(nas, id);
                if let Some(e) = &mut self.nas.edit {
                    e.wish.smb = on;
                }
                self.fill_edit();
            }
            Click::Nfs(nas, id, on) => {
                self.open_dataset(nas, id);
                if let Some(e) = &mut self.nas.edit {
                    e.wish.nfs = on;
                }
                self.fill_edit();
            }
            Click::Edited => self.edited(),
            Click::PutBack => self.put_back(),
            Click::LeaveIt => {
                self.settings.open_change = None;
                self.save();
                self.show_nas();
            }
            Click::Server(key, how) => {
                if let Some(e) = &mut self.nas.edit {
                    e.servers.insert(key, how);
                }
                self.plan_edit();
                self.show_edit();
            }
            Click::TakeOver => self.take_over(),
            Click::Copy(c) => self.on_copy_click(c),
            Click::Apply => self.apply(),
            Click::Cancel => {
                self.nas.edit = None;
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
        self.nas.edit = None;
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
            return self.say_nas("This PC has no SSH key yet. Make one on the SSH Keys page first.", true);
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
                None => (String::new(), format!("{}, {}. Give it one on the Virtual Machines page with Set IP and DNS Name", m.name, m.place())),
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

    /// The datasets that are shared by NFS, for the list of a new machine.
    pub fn nas_shares(&self) -> Vec<crawlspace::core::settings::NasShare> {
        let one = |a: &String, r: &Read| r.datasets.iter().filter(|d| r.is_nfs(d)).map(|d| crawlspace::core::settings::NasShare { server: host_of(a).to_lowercase(), path: d.path.clone(), name: d.name().into() }).collect::<Vec<_>>();
        self.nas.list.iter().filter_map(|(a, o)| Some(one(a, o.reading.as_ref()?))).flatten().collect()
    }
}

fn hex_of_now() -> String {
    format!("{:04x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() & 0xffff))
}
