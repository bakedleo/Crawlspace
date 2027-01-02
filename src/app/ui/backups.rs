//! The page Backups: looks at what runs while somebody can see it, and stops it.

use super::sheets::{root, At, Task as Work, Who};
use super::*;
use crawlspace::core::backups::{self as page, Board, Run as Running, Page};
use crawlspace::core::copies::{stop_mark, Copy, Moved, Task, Went};
use crawlspace::core::hardware::Backup;
use crawlspace::core::history::About;
use crawlspace::core::table::Row;
use crawlspace::net::backups::Stop;
use crawlspace::net::copies as work;
use std::collections::{BTreeMap, BTreeSet};

/// How often everything is asked, and how often only what runs while nothing is known to run. What
/// runs is asked at each tick.
const ALL: Duration = Duration::from_secs(60);
const QUIET: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct State {
    /// By connection.
    pub(super) boards: BTreeMap<String, Result<Board, String>>,
    /// The questions that have no answer yet.
    asking: BTreeSet<String>,
    all_at: Option<Instant>,
    quiet_at: Option<Instant>,
    /// The copy that is being started, by its key on the page.
    pub starting: Option<String>,
    /// What is being stopped, by its key on the page.
    stopping: BTreeSet<String>,
    /// The copies that went on after a stop.
    unstopped: Vec<String>,
    /// Machines whose backup the user stopped while Crawlspace waits for the end of it.
    halted: BTreeSet<Who>,
    /// The copies that are turned off once they have stopped, as "TrueNAS/copy".
    pub pausing: BTreeSet<String>,
}

pub enum Done {
    Board(String, Result<Box<Board>, String>),
    Runs(String, Result<Vec<Running>, String>),
    Copies(String, Result<Vec<(String, Task)>, String>),
    /// The connection, what was stopped, and how that went.
    Run(String, Box<Running>, Result<Stop, String>),
    /// The TrueNAS, the copy, and when it ended there.
    Copy(String, Box<Copy>, Result<Option<i64>, String>),
}

fn done(d: Done) {
    push(Cmd::Backups(d));
}

fn run_key(host: &str, r: &Running) -> String {
    format!("run {host}/{}", r.id)
}

fn copy_key(on: &str, id: &str) -> String {
    format!("stop copy {on}/{id}")
}

/// Stops it, and frees the machine if the stop has left it locked.
async fn stop(client: Arc<Client>, host: Option<String>, r: &Running) -> Result<Stop, String> {
    match client.stop_backup(r).await? {
        Stop::Through => return Ok(Stop::Through),
        Stop::Done => {}
        Stop::Root => {
            root(client.address(), format!("stop {}", r.id), 120, |_| {}).await?;
        }
    }
    let end = client.backup_stopped(r, Duration::from_secs(90)).await?;
    if let (Stop::Done, Some(vmid)) = (&end, r.vmid()) {
        // (Proxmox takes the lock away by itself if the backup still could)
        tokio::time::sleep(Duration::from_secs(3)).await;
        if client.is_locked_for_backup(&r.node, vmid).await {
            let freed = match host {
                Some(h) => root(h, format!("unlock {vmid}"), 60, |_| {}).await,
                None => Err("SSH has no address for this host.".into()),
            };
            freed.map_err(|why| format!("The backup is stopped, but Proxmox still keeps the machine locked for it. Run this on the host {}: qm unlock {vmid}. {why}", r.node))?;
        }
    }
    Ok(end)
}

impl App {
    pub(super) fn on_backups(&self) -> bool {
        self.main.as_ref().is_some_and(|w| matches!(w.get_page(), 12 | 20))
    }

    /// Something of it can be seen.
    fn sees_backups(&self) -> bool {
        let Some(w) = self.main.as_ref().filter(|w| w.window().is_visible()) else { return false };
        matches!(self.top(), Some(At::Kept(_) | At::Older(..))) || self.sheets.stack.is_empty() && matches!(w.get_page(), 10 | 12 | 17 | 20)
    }

    pub fn open_backups(&mut self) {
        self.look_at_backups();
        self.look_for_left();
        self.show_sheets();
        self.backups_tick();
    }

    /// Something runs, as far as known: the menu says so.
    pub(super) fn backups_run(&self) -> bool {
        // (by what the page shows: two connections to one cluster both know a backup)
        !self.backup_runs().is_empty()
    }

    /// Everything is asked again at the next tick.
    pub fn look_at_backups(&mut self) {
        self.backups.all_at = None;
    }

    fn show_backups(&self) {
        self.show_nas();
    }

    // ------------------------------------------------------------ asking

    /// Called every two seconds.
    pub fn backups_tick(&mut self) {
        let sees = self.sees_backups();
        if !sees {
            self.backups.all_at = None;
            // (the menu says when one runs, as long as the window is there)
            if !self.main.as_ref().is_some_and(|w| w.window().is_visible()) {
                return;
            }
        }
        if self.demo {
            return self.demo_tick();
        }
        let now = Instant::now();
        let all = sees && self.backups.all_at.is_none_or(|t| now >= t);
        let quiet = all || self.backups.quiet_at.is_none_or(|t| now >= t);
        if all {
            self.backups.all_at = Some(now + ALL);
        }
        if quiet {
            self.backups.quiet_at = Some(now + if sees { QUIET } else { ALL });
        }
        let hosts: Vec<(String, Vec<String>)> = machines::shown(&self.hosts).filter(|h| h.link == Link::Connected).map(|h| (h.id.clone(), h.reading.nodes.iter().filter(|n| n.online).map(|n| n.name.clone()).collect())).collect();
        for (id, nodes) in hosts {
            let Some(client) = self.runs.get(&id).map(|r| r.client.clone()) else { continue };
            let was = self.backups.boards.get(&id).and_then(|b| b.as_ref().ok()).map(|b| b.runs.clone()).unwrap_or_default();
            let known = self.backups.boards.get(&id).is_some_and(|b| b.is_ok());
            if (all || quiet && !known) && self.backups.asking.insert(format!("all {id}")) {
                let (client, id, nodes, was) = (client.clone(), id.clone(), nodes.clone(), was.clone());
                self.rt.spawn(async move { done(Done::Board(id, client.backup_board(&nodes, &was).await.map(Box::new).map_err(|e| e.to_string()))) });
            }
            // (a list that was never read comes with everything)
            if known && !all && (quiet || sees && !was.is_empty()) && self.backups.asking.insert(format!("runs {id}")) {
                self.rt.spawn(async move { done(Done::Runs(id, client.backup_runs(&nodes, &was).await.map_err(|e| e.to_string()))) });
            }
        }
        for (address, client, r) in self.nas.quiet() {
            let copies = r.iter().flat_map(|r| &r.copies).filter_map(|c| c.task.as_ref());
            let (any, runs) = copies.fold((false, false), |(_, runs), t| (true, runs || t.went == Went::Running));
            if any && (quiet || sees && runs) && !self.nas.is_busy() && self.backups.asking.insert(format!("copies {address}")) {
                self.rt.spawn(async move { done(Done::Copies(address, work::look(&client).await)) });
            }
        }
    }

    pub fn on_backup(&mut self, d: Done) {
        match d {
            Done::Board(id, r) => {
                self.backups.asking.remove(&format!("all {id}"));
                self.backups.boards.insert(id, r.map(|b| *b));
            }
            Done::Runs(id, r) => {
                self.backups.asking.remove(&format!("runs {id}"));
                match (r, self.backups.boards.get_mut(&id)) {
                    (Ok(r), Some(Ok(b))) => {
                        // (one that ended has left something)
                        if b.runs.iter().any(|o| !r.iter().any(|n| n.id == o.id)) {
                            self.backups.all_at = None;
                        }
                        b.runs = r;
                    }
                    (Err(why), _) => log::info!("backups that run: {why}"),
                    _ => {}
                }
            }
            Done::Copies(address, r) => {
                self.backups.asking.remove(&format!("copies {address}"));
                match r {
                    Ok(all) if !self.nas.is_busy() => self.copies_seen(&address, all),
                    Ok(_) => {}
                    Err(why) => log::info!("copies that run: {why}"),
                }
            }
            Done::Run(host, r, how) => self.run_stopped(host, *r, how),
            Done::Copy(on, c, how) => self.copy_stopped(on, *c, how),
        }
        self.show_backups();
    }

    fn copies_seen(&mut self, address: &str, all: Vec<(String, Task)>) {
        let Some(r) = self.nas.list.get_mut(address).and_then(|o| o.reading.as_mut()) else { return };
        let mut ended = false;
        for (id, t) in all {
            let Some(c) = r.copies.iter_mut().find(|c| c.id == id) else { continue };
            let Some(was) = c.task.as_mut().filter(|o| o.id == t.id) else { continue };
            if was.went == Went::Running && t.went != Went::Running {
                ended = true;
                self.backups.unstopped.retain(|k| *k != copy_key(address, &id));
            }
            *was = t;
        }
        self.mark_stopped();
        if ended {
            // (how large it is now, and its older versions)
            self.watch.soon();
            self.warn("");
        }
    }

    /// What the user stopped is no failure, though the TrueNAS says so. True: something changed.
    pub fn mark_stopped(&mut self) -> bool {
        let mut new = false;
        for (on, o) in &mut self.nas.list {
            for c in o.reading.iter_mut().flat_map(|r| &mut r.copies).filter(|c| c.task.as_ref().is_some_and(|t| t.went == Went::Bad)) {
                let now = self.backups.stopping.contains(&copy_key(on, &c.id));
                c.mark_stopped(on, &self.settings.stopped, now);
                new |= c.task.as_ref().is_some_and(|t| t.went != Went::Bad);
            }
        }
        new
    }

    fn remember_stop(&mut self, mark: String) {
        self.settings.stopped.push(mark);
        let extra = self.settings.stopped.len().saturating_sub(100);
        self.settings.stopped.drain(..extra);
        self.save();
    }

    // ------------------------------------------------------------ the page

    /// For the pages Overview and Activity: what runs now.
    pub(super) fn backup_runs(&self) -> Vec<Row> {
        self.with_backups(page::runs)
    }

    /// The same for one machine.
    pub(super) fn running_row(&self, who: &Who) -> Option<Row> {
        let r = self.backups.boards.get(&who.0)?.as_ref().ok()?.run_of(who.1)?;
        let key = run_key(&who.0, r);
        self.backup_runs().into_iter().find(|r| r.key == key)
    }

    /// Where a backup of this machine goes.
    pub(super) fn store_for(&self, conn: &str, vmid: u32) -> Option<String> {
        let board = self.backups.boards.get(conn).and_then(|b| b.as_ref().ok()).and_then(|b| b.store_for(vmid));
        board.or_else(|| match self.sheets.looks.get(&(conn.to_string(), vmid)) {
            Some(Ok(l)) => l.backup_stores.first().cloned(),
            _ => None,
        })
    }

    /// Proxmox has a storage for backups there, and may be told to use it each night.
    pub(super) fn can_back_up(&self, conn: &str) -> bool {
        let there = self.backups.boards.get(conn).and_then(|b| b.as_ref().ok()).is_some_and(|b| !b.stores.is_empty());
        there && (self.demo || self.root.get(conn).is_some_and(|r| *r >= ssh::Root::Nightly))
    }

    pub(super) fn with_backups<R>(&self, make: impl FnOnce(&Page) -> R) -> R {
        let shown: Vec<&Host> = machines::shown(&self.hosts).collect();
        let hosts: Vec<page::Host> = shown
            .iter()
            .map(|h| page::Host {
                id: &h.id,
                name: if h.reading.cluster.is_empty() { &h.name } else { &h.reading.cluster },
                machines: &h.reading.machines,
                board: match (&h.link, self.backups.boards.get(&h.id)) {
                    (Link::Failed(why), _) => Some(Err(why)),
                    (_, b) => b.map(|b| b.as_ref().map_err(String::as_str)),
                },
            })
            .collect();
        let mut copies: Vec<(&str, &str, &Copy)> = self.nas.readings().flat_map(|(a, r)| r.copies.iter().map(move |c| (a.as_str(), watch::short(a), c))).collect();
        // (by what they are of, whichever TrueNAS has them)
        copies.sort_by_key(|(_, _, c)| (c.task.is_none(), c.task.as_ref().map_or(c.name(), |t| t.source.rsplit('/').next().unwrap_or_default()).to_lowercase()));
        let busy = Work::BackUp(String::new()).busy();
        let starting: Vec<String> = self.sheets.working.iter().filter(|(_, t)| *t == busy).map(|((h, v), _)| format!("vm {h}/{v}")).chain(self.backups.starting.clone()).collect();
        let stopping: Vec<String> = self.backups.stopping.iter().cloned().collect();
        let mut sets: Vec<page::Set> = vec![];
        for (a, r) in self.nas.readings() {
            sets.extend(r.datasets.iter().filter(|d| d.is_ours()).map(|d| page::Set { nas: a, id: &d.id, nightly: r.nights.iter().any(|n| n.dataset == d.id), taken: r.taken.get(&d.id).copied(), locked: d.locked }));
        }
        sets.sort_by_key(|s| s.id.rsplit('/').next().unwrap_or_default().to_lowercase());
        make(&Page {
            sets: &sets,
            left: self.left(),
            hosts: &hosts,
            nas: self.nas.list.len(),
            reading: self.nas.list.values().any(|o| o.reading.is_none() && o.is_reading()),
            copies: &copies,
            starting: &starting,
            stopping: &stopping,
            unstopped: &self.backups.unstopped,
            stopped: &self.settings.stopped,
            now: chrono::Local::now(),
        })
    }

    // ------------------------------------------------------------ clicks

    /// "stop copy TrueNAS/id" or "run connection/task", without the first word.
    pub(super) fn stop_it(&mut self, word: &str, rest: &str) {
        match (word, rest.strip_prefix("copy ").and_then(|k| self.copy_at(k))) {
            ("run", _) => self.stop_run(rest),
            (_, Some((on, c))) => self.stop_copy(on, c),
            _ => {}
        }
    }

    pub(super) fn who(key: &str) -> Option<Who> {
        let (host, vmid) = key.rsplit_once('/')?;
        Some((host.into(), vmid.parse().ok()?))
    }

    /// By "connection/number", from the page Backups.
    pub(super) fn back_up_machine(&mut self, key: &str) {
        let Some(who) = Self::who(key) else { return };
        if self.demo {
            if let Some(Ok(b)) = self.backups.boards.get_mut(&who.0) {
                b.runs.push(Running { node: "pve".into(), id: page::demo_id("pve", who.1), only: Some(who.1), started: chrono::Utc::now().timestamp(), ..Default::default() });
            }
            return self.show_backups();
        }
        self.back_up_now(&who);
        // (to see it run soon)
        self.look_at_backups();
    }

    /// `key`: the connection and what Proxmox calls the task.
    fn stop_run(&mut self, key: &str) {
        let Some((host, id)) = key.split_once('/') else { return };
        let Some(Ok(b)) = self.backups.boards.get(host) else { return };
        let Some(r) = b.runs.iter().find(|r| r.id == id).cloned() else { return };
        if !self.backups.stopping.insert(run_key(host, &r)) {
            return;
        }
        self.notice("", false);
        if let Some(who) = r.only.map(|v| (host.to_string(), v)).filter(|w| self.sheets.working.contains_key(w)) {
            self.backups.halted.insert(who);
        }
        let host = host.to_string();
        if self.demo {
            slint::Timer::single_shot(Duration::from_millis(1500), move || done(Done::Run(host.clone(), Box::new(r.clone()), Ok(Stop::Done))));
        } else if let Some(client) = self.runs.get(&host).map(|r| r.client.clone()) {
            let address = self.node_address(&host, &r.node);
            self.rt.spawn(async move {
                let how = stop(client, address, &r).await;
                done(Done::Run(host, Box::new(r), how));
            });
        }
        self.show_backups();
    }

    /// Whether the user stopped the backup of this machine. Asked once, when it ends.
    pub(super) fn was_stopped(&mut self, who: &Who) -> bool {
        self.backups.halted.remove(who)
    }

    fn run_stopped(&mut self, host: String, r: Running, how: Result<Stop, String>) {
        self.backups.stopping.remove(&run_key(&host, &r));
        self.look_at_backups();
        let what = r.only.or(r.vmid()).map_or("Several Machines".into(), |v| self.name_of(&(host.clone(), v)));
        if let Some(Ok(b)) = self.backups.boards.get_mut(&host).filter(|_| how.is_ok()) {
            b.runs.retain(|o| o.id != r.id);
            if let (true, Some(v)) = (self.demo, r.only) {
                b.ended.insert(v, page::Ended { id: r.id.clone(), at: chrono::Utc::now().timestamp(), why: Some("interrupted by signal".into()) });
            }
        }
        if let (Err(_), Some(v)) = (&how, r.only) {
            // (if it fails later, that is a failure)
            self.backups.halted.remove(&(host.clone(), v));
        }
        if how == Ok(Stop::Done) {
            self.remember_stop(r.id.clone());
        }
        self.told_stop(&what, how.map(|s| s == Stop::Done));
    }

    /// Writes down how a stop went, and says it. Ok(false): it was through before.
    fn told_stop(&mut self, what: &str, how: Result<bool, String>) {
        match how {
            Ok(true) => {
                self.record(About::Backup, "Stopped the Backup", what, "", false);
                self.show_sheets();
            }
            Ok(false) => self.say_sheet(&format!("The backup of {what} was done before it could be stopped."), false),
            Err(why) => {
                log::warn!("stopping a backup: {why}");
                self.record(About::Backup, "Stopping the Backup Failed", what, why.clone(), true);
                self.say_sheet(&why, true);
            }
        }
    }

    pub(super) fn is_stopping(&self, on: &str, id: &str) -> bool {
        self.backups.stopping.contains(&copy_key(on, id))
    }

    pub(super) fn stop_copy(&mut self, on: String, c: Copy) {
        let Some(client) = self.nas.list.get(&on).map(|o| o.client.clone()) else { return };
        if !self.backups.stopping.insert(copy_key(&on, &c.id)) {
            return;
        }
        self.notice("", false);
        if self.demo {
            slint::Timer::single_shot(Duration::from_millis(1500), move || done(Done::Copy(on.clone(), Box::new(c.clone()), Ok(Some(chrono::Utc::now().timestamp_millis())))));
        } else {
            self.rt.spawn(async move {
                let how = work::halt(&client, &c, Duration::from_secs(180)).await;
                done(Done::Copy(on, Box::new(c), how));
            });
        }
        self.show_backups();
    }

    fn copy_stopped(&mut self, on: String, c: Copy, how: Result<Option<i64>, String>) {
        if let Ok(Some(at)) = how {
            self.remember_stop(stop_mark(&on, &c.id, at));
            // (until the TrueNAS is asked again)
            let now = self.nas.list.get_mut(&on).and_then(|o| o.reading.as_mut()).and_then(|r| r.copies.iter_mut().find(|o| o.id == c.id)).and_then(|c| c.task.as_mut());
            if let Some(t) = now.filter(|t| t.went == Went::Running) {
                (t.went, t.at, t.moved) = (Went::Stopped, Some(at), Moved::default());
            }
        }
        let key = copy_key(&on, &c.id);
        self.backups.stopping.remove(&key);
        self.backups.unstopped.retain(|k| *k != key);
        if how.is_err() {
            self.backups.unstopped.push(key);
        }
        self.backups.quiet_at = None;
        self.watch.soon();
        let title = self.copy_title(&on, &c);
        let pause = self.backups.pausing.remove(&format!("{on}/{}", c.id)) && how.is_ok();
        self.told_stop(&title, how.map(|at| at.is_some()));
        if pause {
            if let Some((on, c)) = self.copy_at(&format!("{on}/{}", c.id)) {
                self.pause_copy(on, c);
            }
        }
    }

    // ------------------------------------------------------------ the demo

    /// The demo: this machine is backed up each night from now on, or not any more.
    pub(super) fn demo_plan(&mut self, who: &Who, to: Option<&str>) {
        let n = &self.settings.night;
        let Some(Ok(b)) = self.backups.boards.get_mut(&who.0) else { return };
        b.demo_plan(who.1, to, n.hour, n.days);
    }

    fn demo_tick(&mut self) {
        let now = chrono::Utc::now();
        for h in &self.hosts {
            let b = self.backups.boards.entry(h.id.clone()).or_insert_with(|| Ok(page::demo(&h.id, now.timestamp())));
            let Ok(b) = b else { continue };
            let stopping = &self.backups.stopping;
            let mut through = vec![];
            b.runs.retain_mut(|r| {
                let on = stopping.contains(&run_key(&h.id, r)) || r.demo_step();
                through.extend(r.only.filter(|_| !on));
                on
            });
            for v in through {
                b.last.insert(v, Backup { id: format!("backup-server:backup/{v}"), at: now.timestamp(), size: 9 << 30, protected: false });
                b.ended.remove(&v);
            }
        }
        for (on, o) in &mut self.nas.list {
            for c in o.reading.iter_mut().flat_map(|r| &mut r.copies) {
                let id = copy_key(on, &c.id);
                let Some(t) = c.task.as_mut().filter(|t| t.went == Went::Running && !self.backups.stopping.contains(&id)) else { continue };
                let p = t.moved.percent.unwrap_or(0) + 1;
                let total = t.moved.total.max(48 << 30);
                t.moved = Moved { percent: Some(p), sent: total / 100 * p as u64, total };
                if p >= 100 {
                    (t.went, t.at, t.whole, t.moved) = (Went::Good, Some(now.timestamp_millis()), true, Moved::default());
                }
            }
        }
        self.show_backups();
    }
}
