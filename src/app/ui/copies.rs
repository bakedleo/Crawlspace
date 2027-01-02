//! Nightly snapshots and backups of datasets: the tab of a dataset, the page of an ended backup, and
//! the work on the TrueNAS servers.

use super::nas::{host_of, Done};
use super::sheets::At;
use super::*;
use crawlspace::core::copies::{self as copy, Copy, Place, Task, Went};
use crawlspace::core::health::{Keep as Night, Version};
use crawlspace::core::history::About;
use crawlspace::core::nas::Dataset;
use crawlspace::core::sheet::{ic, Line, Sheet, IDLE};
use crawlspace::core::storage::{self, End, Keep};
use crawlspace::core::table::{btn, buttons, cell, col, dim, plain, row};
use crawlspace::net::copies as work;
use crawlspace::net::nas::Nas;

/// One thing that is done on a TrueNAS, or on two.
#[derive(Debug, Clone)]
pub enum Op {
    /// The TrueNAS, its dataset, and whether it gets a snapshot each night.
    Nightly(String, String, bool),
    Snapshot(String, String),
    /// The dataset, the TrueNAS that copies it and the pool there, and a copy to go on with.
    Start { nas: String, id: String, to: String, pool: String, into: Option<String> },
    Run(String, Copy),
    Change(String, Copy),
    /// On again, or off for a while.
    Turn(String, Copy, bool),
    /// It ends. True: the dataset still gets its snapshots.
    Stop(String, Copy, bool),
    Erase(String, Copy),
    /// The copy is a normal dataset then, with this id.
    Take(String, Copy, String),
    Share(String, Copy),
}

/// What is written down about it, and what it ends with.
#[derive(Debug, Clone, Default)]
pub struct Said {
    /// For the page Activity, or "".
    pub title: String,
    pub on: String,
    /// A notice for when it worked, or "".
    pub text: String,
    /// The page that it was started on is closed then.
    pub ends: bool,
    /// Opened in File Explorer then.
    pub open: Option<String>,
}

/// With the TrueNAS servers that it needs.
struct Ready {
    op: Op,
    from: Option<Arc<Nas>>,
    to: Arc<Nas>,
    /// Why there is no first one.
    away: String,
    shared: bool,
    night: Night,
}

impl Ready {
    async fn run(self) -> Result<String, String> {
        let Ready { op, from, to, away, shared, night } = self;
        let first = || from.as_deref().ok_or(away.clone());
        match op {
            Op::Nightly(_, id, on) => to.nightly(&[id], on.then_some(night)).await.map(|_| String::new()),
            Op::Snapshot(_, id) => to.take_snapshot(&id).await.map(|_| String::new()),
            Op::Start { id, pool, into, .. } => work::start(first()?, &to, &work::Order { source: id, pool, days: night.days, hour: night.hour, into }).await.map(|_| String::new()),
            Op::Run(_, c) => work::run(first()?, &to, &c).await.map(|_| String::new()),
            Op::Change(_, c) => work::change(first()?, &to, &c, night.days, night.hour).await.map(|_| String::new()),
            Op::Turn(_, c, on) => work::turn(from.as_deref(), &to, &c, shared, on).await,
            Op::Stop(_, c, keep) => work::stop(from.as_deref(), &to, &c, shared, keep.then_some(night)).await,
            Op::Erase(_, c) => work::erase(&to, &c).await.map(|_| String::new()),
            Op::Take(_, c, id) => work::take(from.as_deref(), &to, &c, shared, &id).await,
            Op::Share(_, c) => work::share(&to, &c, true).await.map(|_| String::new()),
        }
    }
}

fn last(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn short(address: &str) -> &str {
    super::watch::short(address)
}

impl App {
    /// The copy that is renewed from a dataset, and the TrueNAS with it.
    pub(super) fn copy_of(&self, address: &str, id: &str) -> Option<(&String, &Copy)> {
        let is = |t: &Task| t.source == id && t.host.eq_ignore_ascii_case(host_of(address));
        self.nas.readings().find_map(|(on, r)| Some((on, r.copies.iter().find(|c| c.task.as_ref().is_some_and(is))?)))
    }

    /// Where a dataset can be backed up to.
    fn places(&self, address: &str, id: &str) -> Vec<Place> {
        copy::places(self.nas.readings(), address, (!id.is_empty()).then(|| (host_of(address), id)))
    }

    /// The pools that several datasets can be backed up to.
    pub(super) fn all_places(&self) -> Vec<Place> {
        copy::places(self.nas.readings(), "", None)
    }

    /// One snapshot each night for a backup and for the user, and none on the first TrueNAS that is
    /// too old and that it would keep for good.
    pub(super) fn tidy_copies(&self) {
        // (one that does not answer could have a copy that needs them)
        if self.demo || self.nas.list.values().any(|o| o.reading.is_none()) {
            return;
        }
        for (address, one) in &self.nas.list {
            for d in one.reading.iter().flat_map(|r| &r.datasets) {
                let is = |c: &Copy| c.is_left_from(host_of(address), &d.id) || c.task.as_ref().is_some_and(|t| t.source == d.id && t.host.eq_ignore_ascii_case(host_of(address)));
                let found: Vec<(&nas::One, &Copy)> = self.nas.list.values().flat_map(|o| o.reading.iter().flat_map(move |r| r.copies.iter().map(move |c| (o, c)))).filter(|(_, c)| is(c)).collect();
                // (an ended one has no days of its own)
                let Some(days) = found.iter().filter_map(|(_, c)| c.task.as_ref().map(|t| t.days)).max() else { continue };
                let all: Vec<(Arc<Nas>, String)> = found.iter().map(|(o, c)| (o.client.clone(), c.id.clone())).collect();
                let (client, source, address) = (one.client.clone(), d.id.clone(), address.clone());
                self.rt.spawn(async move {
                    match work::tidy(&client, &source, &all, days).await {
                        Ok(n) => sheets::done(sheets::Done::Tidied(address, n, true)),
                        Err(why) => log::warn!("{address}: old snapshots of a backup: {why}"),
                    }
                });
            }
        }
    }

    /// The TrueNAS and the dataset that a copy was made from, if it is not renewed any more.
    fn left_from(&self, on: &str, c: &Copy) -> Option<(String, String)> {
        self.nas.readings().filter(|(a, _)| *a != on).find_map(|(a, r)| Some((a.clone(), r.datasets.iter().find(|d| c.is_left_from(host_of(a), &d.id))?.id.clone()))).filter(|(a, id)| self.copy_of(a, id).is_none())
    }

    pub(super) fn copy_at(&self, key: &str) -> Option<(String, Copy)> {
        let (on, id) = key.split_once('/')?;
        let c = self.nas.list.get(on)?.reading.as_ref()?.copies.iter().find(|c| c.id == id)?;
        Some((on.into(), c.clone()))
    }

    /// The connected TrueNAS that a copy comes from.
    pub(super) fn origin(&self, t: &Task) -> Option<(&String, &nas::One)> {
        self.nas.list.iter().find(|(a, _)| host_of(a).eq_ignore_ascii_case(&t.host))
    }

    /// Another TrueNAS copies the same dataset, too.
    fn is_shared(&self, on: &str, c: &Copy) -> bool {
        let Some(t) = &c.task else { return false };
        self.nas.readings().flat_map(|(a, r)| r.copies.iter().map(move |o| (a, o))).any(|(a, o)| (a != on || o.id != c.id) && o.task.as_ref().is_some_and(|o| o.source == t.source && o.host == t.host))
    }

    /// Both are virtual machines of the same Proxmox host.
    fn together(&self, a: &str, b: &str) -> Option<String> {
        let host = |n: &str| {
            let mut all = machines::shown(&self.hosts).flat_map(|h| h.reading.machines.iter().map(move |m| (&h.id, m))).filter(|(_, m)| m.is_nas() && m.address().is_some_and(|x| x.eq_ignore_ascii_case(host_of(n)))).map(|(h, m)| (h.clone(), m.node.clone()));
            all.next()
        };
        let (a, b) = (host(a)?, host(b)?);
        (a == b).then_some(a.1)
    }

    /// All datasets that are known there, the copies too.
    fn taken(&self, on: &str) -> Vec<String> {
        self.nas.list.get(on).and_then(|o| o.reading.as_ref()).map(|r| r.datasets.iter().map(|d| d.id.clone()).chain(r.copies.iter().map(|c| c.id.clone())).collect()).unwrap_or_default()
    }

    fn night_of(&self, nas: &str, id: &str) -> Option<&crawlspace::core::health::Night> {
        self.nas.list.get(nas)?.reading.as_ref()?.nights.iter().find(|n| n.dataset == id)
    }

    /// What a dataset has now.
    pub(super) fn keeps(&self, nas: &str, id: &str) -> Keep {
        if self.copy_of(nas, id).is_some() { Keep::Backup } else if self.night_of(nas, id).is_some() { Keep::Snapshots } else { Keep::Off }
    }

    // ------------------------------------------------------------ work

    /// Does all of it, one after another, and writes it down. What comes after something that failed
    /// is not done.
    pub(super) fn do_all(&mut self, ops: Vec<Op>, said: Said) {
        if self.nas.is_busy() {
            return self.say_sheet("Something else is being changed on the TrueNAS servers now. Try again in a moment.", true);
        }
        if ops.is_empty() {
            return;
        }
        self.notice("", false);
        if let [Op::Run(on, c)] | [Op::Turn(on, c, true), Op::Run(..)] = &ops[..] {
            self.backups.starting = Some(format!("copy {on}/{}", c.id));
        }
        self.nas.copying = true;
        if self.demo {
            for op in &ops {
                self.made_up(op);
            }
            slint::Timer::single_shot(Duration::from_millis(600), move || push(Cmd::Nas(Done::Copied(vec![], Ok(String::new()), said))));
            return self.show_nas();
        }
        let n = &self.settings.night;
        let night = Night { days: n.days, hour: n.hour };
        let client = |a: &str| self.nas.list.get(a).map(|o| o.client.clone());
        let (mut ready, mut touched) = (vec![], std::collections::BTreeSet::new());
        for op in ops {
            let (from, to, shared, away) = match &op {
                Op::Nightly(nas, ..) | Op::Snapshot(nas, _) => (None, nas.clone(), false, String::new()),
                Op::Start { nas, to, .. } => (Some(nas.clone()), to.clone(), false, format!("{nas} is not connected.")),
                Op::Run(on, c) | Op::Change(on, c) | Op::Turn(on, c, _) | Op::Stop(on, c, _) | Op::Erase(on, c) | Op::Take(on, c, _) | Op::Share(on, c) => {
                    let away = c.task.as_ref().map(|t| format!("{} is not connected.", t.host)).unwrap_or_default();
                    (c.task.as_ref().and_then(|t| self.origin(t)).map(|(a, _)| a.clone()), on.clone(), self.is_shared(on, c), away)
                }
            };
            let Some(b) = client(&to) else { continue };
            touched.extend(from.clone());
            touched.insert(to);
            ready.push(Ready { from: from.as_deref().and_then(client), to: b, op, away, shared, night });
        }
        let touched: Vec<(String, Arc<Nas>)> = touched.into_iter().filter_map(|a| Some((a.clone(), client(&a)?))).collect();
        self.rt.spawn(async move {
            let mut done = Ok(String::new());
            let many = ready.len() > 1;
            for r in ready {
                let name = match &r.op {
                    Op::Nightly(_, id, _) | Op::Snapshot(_, id) | Op::Start { id, .. } => last(id).to_string(),
                    Op::Run(_, c) | Op::Change(_, c) | Op::Turn(_, c, _) | Op::Stop(_, c, _) | Op::Erase(_, c) | Op::Take(_, c, _) | Op::Share(_, c) => c.name().to_string(),
                };
                match (r.run().await, &mut done) {
                    (Ok(note), Ok(all)) => all.push_str(&note),
                    (Err(why), d) => {
                        *d = Err(if many { format!("{name}: {why} What comes after it was not done.") } else { why });
                        break;
                    }
                    _ => {}
                }
            }
            let mut now = vec![];
            for (a, n) in touched {
                if let Ok(r) = n.read().await {
                    now.push((a, r));
                }
            }
            push(Cmd::Nas(Done::Copied(now, done, said)));
        });
        self.show_nas();
    }

    /// It is done, or why not.
    pub fn copied_done(&mut self, done: Result<String, String>, said: Said) {
        self.nas.copying = false;
        self.backups.starting = None;
        if !said.title.is_empty() {
            self.record(About::Backup, said.title, said.on, done.as_ref().err().cloned().unwrap_or_default(), done.is_err());
        }
        match done {
            Ok(note) => {
                let s = &mut self.sheets;
                (s.keep, s.ending) = (None, None);
                if said.ends && matches!(s.stack.last(), Some(At::Ended(..))) {
                    self.close_sheets();
                }
                self.notice(format!("{}{note}", said.text).trim(), false);
                if let Some(p) = said.open.filter(|_| !self.demo) {
                    sys::open_url(&p);
                }
                self.tidy_copies();
            }
            Err(why) => self.notice(&why, true),
        }
        if let Some(At::Older(nas, id)) = self.top() {
            self.read_kept(&nas, &id);
        }
        self.look_for_left();
        self.look_at_backups();
        self.look_again();
    }

    /// What the same would do, for `--demo`.
    fn made_up(&mut self, op: &Op) {
        let n = self.settings.night.clone();
        let size = |app: &App, nas: &str, id: &str| app.dataset(nas, id).map_or(0, |(_, d)| d.used);
        let new = |nas: &str, id: &str| Task { id: 9, source: id.into(), host: host_of(nas).into(), days: n.days, hour: n.hour, went: Went::Running, ..Default::default() };
        let (at, used) = match op {
            Op::Nightly(nas, ..) | Op::Snapshot(nas, _) => (nas.clone(), 0),
            Op::Start { nas, id, to, .. } => (to.clone(), size(self, nas, id)),
            Op::Run(on, _) | Op::Change(on, _) | Op::Turn(on, ..) | Op::Stop(on, ..) | Op::Erase(on, _) | Op::Take(on, ..) | Op::Share(on, _) => (on.clone(), 0),
        };
        if let Op::Snapshot(nas, id) = op {
            let at = chrono::Utc::now().timestamp();
            let v = Version { id: format!("{id}@manual-{at}"), used: 0, at, held: false };
            return self.sheets.versions.entry((nas.clone(), id.clone())).or_default().insert(0, v);
        }
        if let Op::Stop(_, c, keep) = op {
            let source = c.task.as_ref().and_then(|t| Some((self.origin(t)?.0.clone(), t.source.clone())));
            if let Some((nas, id)) = source {
                self.made_up(&Op::Nightly(nas, id, *keep));
            }
        }
        let Some(r) = self.nas.list.get_mut(&at).and_then(|o| o.reading.as_mut()) else { return };
        let of = |r: &mut crawlspace::core::nas::Reading, c: &Copy, f: &dyn Fn(&mut Copy)| r.copies.iter_mut().filter(|o| o.id == c.id).for_each(f);
        match op {
            Op::Nightly(_, id, on) => {
                r.nights.retain(|n| n.dataset != *id);
                if *on {
                    r.nights.push(crawlspace::core::health::Night { dataset: id.clone(), days: n.days, hour: n.hour, at: 0 });
                }
            }
            Op::Start { nas, id, pool, into, .. } => {
                let task = Some(new(nas, id));
                match into.as_ref().and_then(|i| r.copies.iter_mut().find(|c| c.id == *i)) {
                    Some(c) => c.task = task,
                    None => {
                        let name = copy::target(&[], pool, host_of(nas), id);
                        r.copies.push(Copy { path: format!("/mnt/{name}"), id: name, used, task, ..Default::default() });
                    }
                }
            }
            Op::Run(_, c) => of(r, c, &|c| {
                if let Some(t) = &mut c.task {
                    (t.went, t.moved) = (Went::Running, copy::Moved { percent: Some(0), sent: 0, total: 48 << 30 });
                }
            }),
            Op::Change(_, c) => of(r, c, &|c| {
                if let Some(t) = &mut c.task {
                    (t.hour, t.days) = (n.hour, n.days);
                }
            }),
            Op::Turn(_, c, on) => of(r, c, &|c| {
                if let Some(t) = &mut c.task {
                    (t.off, t.went) = (!on, if *on { Went::Good } else { Went::Off });
                }
            }),
            Op::Stop(_, c, _) => of(r, c, &|c| c.task = None),
            Op::Erase(_, c) => r.copies.retain(|o| o.id != c.id),
            Op::Take(_, c, id) => {
                r.copies.retain(|o| o.id != c.id);
                r.datasets.push(Dataset { path: format!("/mnt/{id}"), id: id.clone(), used: c.used, ..Default::default() });
            }
            Op::Share(..) | Op::Snapshot(..) => {}
        }
    }

    /// Goes on with a backup that is paused or stopped, or starts one now.
    pub(super) fn run_copy(&mut self, on: String, c: Copy) {
        let Some(t) = &c.task else { return };
        let said = Said { title: if t.off { "Resumed the Backup" } else { "" }.into(), on: self.copy_title(&on, &c), ..Default::default() };
        let mut ops = vec![];
        if t.off {
            ops.push(Op::Turn(on.clone(), c.clone(), true));
        }
        ops.push(Op::Run(on, c));
        self.do_all(ops, said);
    }

    /// Off until it is turned on again. One that runs is stopped first.
    pub(super) fn pause_copy(&mut self, on: String, c: Copy) {
        let Some(t) = &c.task else { return };
        if t.went == Went::Running {
            self.backups.pausing.insert(format!("{on}/{}", c.id));
            return self.stop_copy(on, c);
        }
        let said = Said { title: "Paused the Backup".into(), on: self.copy_title(&on, &c), ..Default::default() };
        self.do_all(vec![Op::Turn(on, c, false)], said);
    }

    /// "photos to nas-backup"
    pub(super) fn copy_title(&self, on: &str, c: &Copy) -> String {
        format!("{} to {}", c.task.as_ref().map_or(c.name(), |t| last(&t.source)), short(on))
    }

    /// All backups of datasets are off for a while, or on again.
    pub(super) fn turn_all(&mut self, go: bool) {
        let all: Vec<(String, Copy)> = self.nas.readings().flat_map(|(a, r)| r.copies.iter().map(move |c| (a.clone(), c.clone()))).filter(|(_, c)| c.task.as_ref().is_some_and(|t| t.off == go)).collect();
        let (running, all): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, c)| !go && c.task.as_ref().is_some_and(|t| t.went == Went::Running));
        let said = Said { title: if go { "Resumed All Backups" } else { "Paused All Backups" }.into(), ..Default::default() };
        self.do_all(all.into_iter().map(|(on, c)| Op::Turn(on, c, go)).collect(), said);
        for (on, c) in running {
            self.pause_copy(on, c);
        }
    }

    /// From the bar above the table: all of these datasets get the same.
    pub(super) fn keep_many(&mut self, all: Vec<(String, String)>, keep: Keep, place: usize) {
        let to = self.all_places().into_iter().nth(place);
        let (mut ops, mut not) = (vec![], vec![]);
        for (nas, id) in &all {
            let (now, copy) = (self.keeps(nas, id), self.copy_of(nas, id).map(|(on, c)| (on.clone(), c.clone())));
            match (keep, copy) {
                _ if now == keep => {}
                (Keep::Backup, _) => match &to {
                    Some(p) if p.nas != *nas => {
                        let into = self.places(nas, id).into_iter().find(|o| o.nas == p.nas && o.pool == p.pool && o.into.is_some()).and_then(|o| o.into).map(|i| i.0);
                        ops.push(Op::Start { nas: nas.clone(), id: id.clone(), to: p.nas.clone(), pool: p.pool.clone(), into });
                    }
                    _ => not.push(last(id).to_string()),
                },
                (_, Some((on, c))) if c.task.as_ref().is_some_and(|t| t.went == Went::Running) => {
                    log::info!("the copy on {on} runs");
                    not.push(last(id).to_string());
                }
                (_, Some((on, c))) => ops.push(Op::Stop(on, c, keep == Keep::Snapshots)),
                (_, None) => ops.push(Op::Nightly(nas.clone(), id.clone(), keep == Keep::Snapshots)),
            }
        }
        if !not.is_empty() {
            let names = crawlspace::core::accounts::listed(&not);
            return self.say_sheet(&if keep == Keep::Backup { format!("{names} can’t be backed up to the TrueNAS that {} on. Pick another one, or leave {} out.", if not.len() == 1 { "it is" } else { "they are" }, if not.len() == 1 { "it" } else { "them" }) } else { format!("A backup of {names} runs now. Stop it first.") }, true);
        }
        let title = match keep {
            Keep::Off => "Turned Off Snapshots and Backup",
            Keep::Snapshots => "Turned On Nightly Snapshots",
            Keep::Backup => "Started Backups",
        };
        let on = crawlspace::core::accounts::listed(&all.iter().map(|a| last(&a.1).to_string()).collect::<Vec<_>>());
        self.do_all(ops, Said { title: title.into(), on, ..Default::default() });
    }

    // ------------------------------------------------------------ the tab of a dataset

    /// Reads the snapshots of a dataset, and of its copy.
    pub(super) fn read_kept(&mut self, nas: &str, id: &str) {
        let copy = self.copy_of(nas, id).filter(|(_, c)| !c.empty && !c.path.is_empty()).map(|(on, c)| (on.clone(), c.id.clone()));
        self.read_versions(nas, id);
        if let Some((on, c)) = copy.filter(|_| !self.demo) {
            self.read_versions(&on, &c);
        }
    }

    pub(super) fn kept_lines(&self, nas: &str, id: &str) -> Vec<Line> {
        let Some((r, d)) = self.dataset(nas, id) else { return vec![] };
        let copy = self.copy_of(nas, id);
        let now = self.keeps(nas, id);
        let n = &self.settings.night;
        let set = copy.and_then(|(_, c)| c.task.as_ref()).map(|t| (t.hour, t.days)).or(self.night_of(nas, id).map(|n| (n.hour, n.days)));
        let all = &self.sheets.versions;
        let versions = all.get(&(nas.to_string(), id.to_string()));
        let there: Vec<String> = copy.and_then(|(on, c)| all.get(&(on.clone(), c.id.clone()))).or(versions.filter(|_| self.demo)).into_iter().flatten().map(|v| v.name().to_string()).collect();
        let places = self.places(nas, id);
        let key = copy.map(|(on, c)| format!("copy {on}/{}", c.id));
        let working = copy.and_then(|(on, c)| match () {
            _ if self.is_stopping(on, &c.id) => Some("Stopping…"),
            _ if self.backups.starting == key => Some("Starting…"),
            _ => None,
        });
        storage::kept(&storage::Kept {
            nas,
            used: d.used,
            older: d.older,
            now,
            wish: self.sheets.keep.unwrap_or(now),
            places: &places,
            place: self.sheets.place.min(places.len().saturating_sub(1)),
            copy: copy.map(|(on, c)| (on.as_str(), c)),
            hour: n.hour,
            days: n.days,
            own: set.filter(|s| *s != (n.hour, n.days)).map(|(h, d)| storage::schedule(h, d)),
            versions: versions.map(Vec::as_slice),
            there: &there,
            can_open: r.smb_of(d).is_some(),
            busy: self.nas.is_busy(),
            together: places.get(self.sheets.place.min(places.len().saturating_sub(1))).and_then(|p| self.together(nas, &p.nas)),
            working,
            before: self.settings.version_days(),
            ending: self.sheets.ending.filter(|_| copy.is_some()),
        })
    }

    pub(super) fn kept_picked(&mut self, nas: String, id: String, key: &str, i: usize) {
        let now = self.keeps(&nas, &id);
        match (key, Keep::of(i), &mut self.sheets.ending) {
            ("end snapshots", _, Some(e)) => e.snapshots = i == 0,
            ("end copy", _, Some(e)) => e.copy = i == 0,
            ("place", ..) => self.sheets.place = i,
            ("keep", k, _) if k == now => self.sheets.keep = None,
            ("keep", Keep::Backup, _) => (self.sheets.keep, self.sheets.place) = (Some(Keep::Backup), 0),
            ("keep", k, _) if now == Keep::Backup => {
                let runs = self.copy_of(&nas, &id).and_then(|c| c.1.task.as_ref()).is_some_and(|t| t.went == Went::Running);
                if runs {
                    return self.say_sheet("The backup runs now. Stop it first.", true);
                }
                self.sheets.ending = Some(End { snapshots: k == Keep::Snapshots, copy: true });
            }
            ("keep", k, _) => {
                let on = k == Keep::Snapshots;
                let said = Said { title: format!("Turned {} Nightly Snapshots", if on { "On" } else { "Off" }), on: format!("{} on {}", last(&id), short(&nas)), ..Default::default() };
                self.do_all(vec![Op::Nightly(nas, id, on)], said);
            }
            _ => {}
        }
        self.show_sheets();
    }

    pub(super) fn kept_act(&mut self, nas: String, id: String, key: &str, word: &str) {
        let copy = self.copy_of(&nas, &id).map(|(on, c)| (on.clone(), c.clone()));
        let name = format!("{} on {}", last(&id), short(&nas));
        match (key, word, copy) {
            ("start", "Cancel", _) => self.sheets.keep = None,
            ("start", ..) => {
                let Some(p) = self.places(&nas, &id).into_iter().nth(self.sheets.place) else { return };
                let said = Said { title: "Started the Backup".into(), on: format!("{} to {}", last(&id), short(&p.nas)), ..Default::default() };
                self.do_all(vec![Op::Start { nas, id, to: p.nas, pool: p.pool, into: p.into.map(|i| i.0) }], said);
            }
            ("end", "Cancel", _) => self.sheets.ending = None,
            ("end", _, Some((on, c))) => {
                let Some(e) = self.sheets.ending else { return };
                let said = Said { title: if e.copy { "Ended the Backup" } else { "Ended the Backup and Deleted the Copy" }.into(), on: self.copy_title(&on, &c), ..Default::default() };
                let mut ops = vec![Op::Stop(on.clone(), c.clone(), e.snapshots)];
                if !e.copy {
                    ops.push(Op::Erase(on, c));
                }
                self.do_all(ops, said);
            }
            ("backup", "End", Some(_)) => self.sheets.ending = Some(End::default()),
            ("backup", _, Some((on, c))) => self.copy_act(on, c, word),
            (_, "Take Snapshot", _) => self.do_all(vec![Op::Snapshot(nas, id)], Said { title: "Took a Snapshot".into(), on: name, ..Default::default() }),
            _ => {}
        }
    }

    /// A button for a backup, on the page Backups or on that of its dataset.
    pub(super) fn copy_act(&mut self, on: String, c: Copy, word: &str) {
        match word {
            "Stop" => self.stop_copy(on, c),
            "Pause" => self.pause_copy(on, c),
            "Log" => {
                let why = c.task.as_ref().map(|t| t.why.trim().to_string()).filter(|w| !w.is_empty());
                self.say_sheet(&format!("{}: {}", self.copy_title(&on, &c), why.as_deref().unwrap_or("The TrueNAS did not say why it failed.")), true);
            }
            "Resume" if c.task.is_none() && self.left_from(&on, &c).is_some() => self.ended_act(on, c.id, "resume", word),
            _ if c.task.is_none() => self.open_sheet(At::Ended(on, c.id)),
            _ => self.run_copy(on, c),
        }
    }

    // ------------------------------------------------------------ an ended backup

    /// A backup by "TrueNAS/copy": the tab of its dataset, or its own page if it has ended.
    pub(super) fn open_copy(&mut self, key: &str) {
        let Some((on, c)) = self.copy_at(key) else { return };
        let from = c.task.as_ref().and_then(|t| Some((self.origin(t)?.0.clone(), t.source.clone()))).filter(|(a, id)| self.dataset(a, id).is_some());
        match from {
            Some((nas, id)) => self.open_dataset(nas, id, 1),
            None => self.open_sheet(At::Ended(on, c.id)),
        }
    }

    /// What the copy would be called as a normal dataset.
    pub(super) fn name_for(&self, on: &str, id: &str) -> String {
        let hosts: Vec<String> = self.nas.list.keys().map(|a| short(a).to_string()).collect();
        self.copy_at(&format!("{on}/{id}")).map(|(_, c)| copy::own_name(&c, &self.taken(on), &hosts)).unwrap_or_default()
    }

    /// Its id then, or why it can't have that name.
    fn becomes(&self, on: &str, c: &Copy) -> Result<String, String> {
        let name = self.sheets.typed.trim();
        let pool = c.id.split('/').next().unwrap_or_default();
        let r = self.nas.list.get(on).and_then(|o| o.reading.as_ref());
        if let Some(why) = r.and_then(|r| crawlspace::core::nas::dataset_problem(r, pool, name)) {
            return Err(why.to_string());
        }
        let id = format!("{pool}/{name}");
        if copy::is_free(&id, &self.taken(on)) { Ok(id) } else { Err(format!("There is a dataset called {id} already")) }
    }

    pub(super) fn ended_page(&self, on: &str, id: &str) -> Sheet {
        let Some((_, c)) = self.copy_at(&format!("{on}/{id}")) else {
            return Sheet { title: last(id).into(), lines: vec![Line::row("gone", ic::INFO, "It Is Not There Any More", "")], ..Default::default() };
        };
        let busy = self.nas.is_busy();
        let (title, state, state_text) = (c.name().to_string(), Some(IDLE), if c.empty { "Not complete" } else { "Ended" }.to_string());
        if let Some(t) = &c.task {
            // (its first TrueNAS is not connected, so only the end of it can be done here)
            let (_, text, about) = c.about(chrono::Local::now());
            let lines = vec![
                Line::row("went", ic::SYNC, text, about),
                Line::row("orphan", ic::INFO, format!("{} Is Not Connected", t.host), format!("{} on it is backed up here. Connect it again to change the backup", t.source)).act("End Backup").off(busy || t.went == Went::Running),
            ];
            return Sheet { title, lines, ..Default::default() };
        }
        let from = self.left_from(on, &c);
        let problem = self.becomes(on, &c).err().unwrap_or_default();
        let lines = storage::ended(&storage::Ended { on, copy: &c, from: from.as_ref().map(|(a, i)| (a.as_str(), i.as_str())), name: &self.sheets.typed, problem: &problem, can_open: !c.path.is_empty() && !c.empty, busy });
        Sheet { title, state: state.unwrap_or(IDLE), state_text, lines, ..Default::default() }
    }

    pub(super) fn ended_act(&mut self, on: String, id: String, key: &str, word: &str) {
        let Some((_, c)) = self.copy_at(&format!("{on}/{id}")) else { return };
        let title = |t: &str, text: String| Said { title: t.into(), on: format!("{} on {}", c.name(), short(&on)), text, ends: true, ..Default::default() };
        match (key, word) {
            (_, "Cancel") => {}
            ("resume", _) => {
                let Some((nas, source)) = self.left_from(&on, &c) else { return };
                let said = title("Resumed the Backup", String::new());
                self.do_all(vec![Op::Start { nas, id: source, to: on, pool: c.id.split('/').next().unwrap_or_default().into(), into: Some(c.id) }], said);
            }
            ("use", _) => {
                let Ok(new) = self.becomes(&on, &c) else { return };
                let said = title("Made the Copy a Normal Dataset", format!("It is {new} on {} now, under Storage.", short(&on)));
                self.do_all(vec![Op::Take(on, c, new)], said);
            }
            ("files", _) => {
                let said = Said { open: Some(format!(r"\\{}\{}", host_of(&on), c.name())), ..Default::default() };
                self.do_all(vec![Op::Share(on, c)], said);
            }
            ("orphan", _) => {
                let said = title("Ended the Backup", String::new());
                self.do_all(vec![Op::Stop(on, c, false)], said);
            }
            ("delete copy", _) => {
                let said = title("Deleted the Copy", String::new());
                self.do_all(vec![Op::Erase(on, c)], said);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ what ended backups left

    /// Looks for snapshots that no backup needs. Only when every TrueNAS answered: a copy on one that
    /// did not could need them.
    pub(super) fn look_for_left(&mut self) {
        if self.demo || self.nas.list.values().any(|o| !o.answers()) {
            return;
        }
        for (address, o) in &self.nas.list {
            let sets: Vec<String> = o.reading.iter().flat_map(|r| &r.datasets).map(|d| d.id.clone()).collect();
            let (mut backed, mut ended) = (vec![], vec![]);
            for (on, r) in self.nas.readings() {
                for c in &r.copies {
                    match &c.task {
                        Some(t) if t.host.eq_ignore_ascii_case(host_of(address)) => backed.push(t.source.clone()),
                        Some(_) => {}
                        None => ended.extend(sets.iter().filter(|s| c.is_left_from(host_of(address), s)).map(|s| (s.clone(), self.nas.list[on].client.clone(), c.id.clone()))),
                    }
                }
            }
            let (client, address) = (o.client.clone(), address.clone());
            self.rt.spawn(async move {
                match work::leftovers(&client, &backed, &ended).await {
                    Ok(all) => push(Cmd::Nas(Done::Left(address, all))),
                    Err(why) => log::info!("{address}: leftover snapshots: {why}"),
                }
            });
        }
    }

    /// How many bytes they hold, and how many there are.
    pub(super) fn left(&self) -> (u64, usize) {
        let all = self.nas.left.values().flatten();
        all.fold((0, 0), |(s, n), v| (s + v.used, n + 1))
    }

    pub(super) fn left_page(&self) -> Sheet {
        let rows = self.nas.left.iter().flat_map(|(a, all)| all.iter().map(move |v| {
            let acts = [btn("Delete").ask("Delete this snapshot? No backup needs it.", "Delete").off(self.nas.is_busy())];
            row(format!("leftover {a} {}", v.id), v.dataset(), vec![cell(last(v.dataset())).icon(ic::CAMERA), dim(short(a)), dim(crawlspace::core::sheet::upper(&crawlspace::core::sheet::when(v.at))), dim(machines::size(v.used)), buttons(acts)])
        }));
        let cols = vec![col("Dataset", 0), col("TrueNAS", 130), col("Taken", 130), col("Holds", 90).right(), col("", 90).right()];
        Sheet { title: "Leftover Snapshots".into(), lines: vec![plain("leftovers", cols, rows.collect())], ..Default::default() }
    }

    /// Deletes these, or all: the TrueNAS and the snapshot.
    pub(super) fn clean_up_left(&mut self, one: Option<(String, String)>) {
        if self.nas.is_busy() {
            return;
        }
        let all: Vec<(String, Vec<String>)> = match one {
            Some((a, v)) => vec![(a, vec![v])],
            None => self.nas.left.iter().map(|(a, all)| (a.clone(), all.iter().map(|v| v.id.clone()).collect())).collect(),
        };
        self.nas.copying = true;
        let n: usize = all.iter().map(|a| a.1.len()).sum();
        for (a, ids) in &all {
            if let Some(l) = self.nas.left.get_mut(a) {
                l.retain(|v| !ids.contains(&v.id));
            }
        }
        let said = Said { title: format!("Deleted {n} Leftover Snapshot{}", if n == 1 { "" } else { "s" }), ..Default::default() };
        let work: Vec<(Arc<Nas>, Vec<String>)> = all.into_iter().filter_map(|(a, ids)| Some((self.nas.list.get(&a)?.client.clone(), ids))).collect();
        let demo = self.demo;
        self.rt.spawn(async move {
            let mut done = Ok(String::new());
            for (client, ids) in work.into_iter().filter(|_| !demo) {
                if let (_, Some(why)) = client.drop_versions(&ids).await {
                    done = Err(format!("Not all could be deleted. {why}"));
                }
            }
            push(Cmd::Nas(Done::Copied(vec![], done, said)));
        });
        self.show_nas();
    }
}
