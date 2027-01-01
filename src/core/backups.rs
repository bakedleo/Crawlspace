//! The page with all backups: the copies of datasets and those of machines, what runs now and how
//! far it is. What a running backup of Proxmox says in its log is read here, too.

use super::arrange::{One, Order};
use super::copies::{Copy, Went};
use super::hardware::Backup;
use super::machines::{size, Machine};
use super::pages::of;
use super::sheet::{ic, section, upper, when, Line, Sheet, BAD, GOOD, IDLE, LOOK};
use chrono::{DateTime, Local};
use serde_json::Value;
use std::collections::BTreeMap;

const DAY: i64 = 24 * 3600;

/// How far a backup of Proxmox is, by its log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    /// The machine that it is at: one job can back up several.
    pub vmid: Option<u32>,
    pub percent: Option<u8>,
    /// In bytes.
    pub done: u64,
    pub total: u64,
    /// In seconds, as it goes now.
    pub left: Option<u64>,
    /// Another backup on the same host has to end first.
    pub waits: bool,
    /// How many lines of the log are read.
    pub lines: u64,
}

/// "1.1 GiB" in bytes.
fn bytes(t: &str) -> Option<u64> {
    let (n, unit) = t.trim().split_once(' ')?;
    let by = match unit {
        "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        "TiB" => 40,
        _ => return None,
    };
    Some((n.parse::<f64>().ok()? * (1u64 << by) as f64) as u64)
}

/// "1h 2m 3s" in seconds.
fn seconds(t: &str) -> Option<u64> {
    t.split_whitespace().try_fold(0, |all, p| {
        let n: u64 = p.get(..p.len() - 1)?.parse().ok()?;
        Some(all + n * match p.chars().last()? { 'd' => 86_400, 'h' => 3600, 'm' => 60, 's' => 1, _ => return None })
    })
}

impl Progress {
    /// Goes on with the next line of the log, such as
    /// "INFO:   3% (1.1 GiB of 32.0 GiB) in 3s, read: 375.9 MiB/s, write: 180.5 MiB/s".
    pub fn read(&mut self, line: &str) {
        let Some(t) = line.strip_prefix("INFO:").map(str::trim) else { return };
        if let Some(rest) = t.strip_prefix("Starting Backup of VM ") {
            *self = Progress { vmid: rest.split(' ').next().and_then(|n| n.parse().ok()), lines: self.lines, ..Default::default() };
        } else if t.contains("waiting for lock") || t.contains("get global lock") && !t.contains("got global lock") {
            self.waits = true;
        } else if t.starts_with("got global lock") || t.starts_with("starting new backup job") {
            self.waits = false;
        } else if let Some((percent, rest)) = t.split_once("% (") {
            let (Ok(percent), Some((amount, rest))) = (percent.trim().parse::<u8>(), rest.split_once(')')) else { return };
            let amount = amount.split(" dirty").next().unwrap_or(amount);
            let Some((done, total)) = amount.split_once(" of ").and_then(|(a, b)| Some((bytes(a)?, bytes(b)?))) else { return };
            let took = rest.trim().strip_prefix("in ").and_then(|r| seconds(r.split(',').next()?));
            (self.waits, self.percent, self.done, self.total) = (false, Some(percent.min(100)), done, total);
            // (the first seconds say little about the rest)
            self.left = took.filter(|s| *s >= 10 && done > 0).map(|s| (s as f64 * (total.saturating_sub(done)) as f64 / done as f64) as u64);
        }
    }
}

/// A backup that Proxmox makes now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Run {
    pub node: String,
    /// What Proxmox calls the task.
    pub id: String,
    /// The one machine that it is for. None: a job for several.
    pub only: Option<u32>,
    /// In seconds.
    pub started: i64,
    pub now: Progress,
}

impl Run {
    /// Out of a list of tasks: those that have not ended.
    pub fn read(v: &Value) -> Option<Run> {
        (is_backup(v) && v["endtime"].is_null()).then_some(())?;
        Some(Run { node: v["node"].as_str()?.into(), id: v["upid"].as_str()?.into(), only: number(&v["id"]), started: v["starttime"].as_i64().unwrap_or(0), now: Progress::default() })
    }

    /// The machine that it is at.
    pub fn vmid(&self) -> Option<u32> {
        self.now.vmid.or(self.only)
    }
}

fn is_backup(v: &Value) -> bool {
    v["type"] == "vzdump"
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64().map(|n| n as u32).or_else(|| v.as_str()?.trim().parse().ok())
}

/// How the last backup of a machine ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ended {
    pub id: String,
    pub at: i64,
    /// None: it is good.
    pub why: Option<String>,
}

/// The last of each machine, out of lists of tasks. A job for several machines does not say which
/// of them failed, so only their newest backup tells how it is with them.
pub fn ended(tasks: &[Value]) -> BTreeMap<u32, Ended> {
    let mut out: BTreeMap<u32, Ended> = BTreeMap::new();
    for t in tasks.iter().filter(|t| is_backup(t)) {
        let (Some(vmid), Some(at), Some(id)) = (number(&t["id"]), t["endtime"].as_i64(), t["upid"].as_str()) else { continue };
        let status = t["status"].as_str().unwrap_or_default();
        let good = status == "OK" || status.starts_with("WARNINGS");
        if out.get(&vmid).is_none_or(|o| o.at < at) {
            out.insert(vmid, Ended { id: id.into(), at, why: (!good).then(|| status.into()) });
        }
    }
    out
}

/// A job that Proxmox starts by itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// Set up by Crawlspace, on the page of the machine.
    pub ours: bool,
    pub storage: String,
    /// As Proxmox writes it, such as "03:00" or "sat 18:15".
    pub when: String,
    all: bool,
    vmids: Vec<u32>,
    but: Vec<u32>,
}

impl Plan {
    /// None: it is off, or for a pool, of which the members are not known here.
    pub fn read(v: &Value) -> Option<Plan> {
        let on = |k: &str| number(&v[k]) == Some(1) || v[k] == true;
        if !v["enabled"].is_null() && !on("enabled") {
            return None;
        }
        let list = |k: &str| v[k].as_str().unwrap_or_default().split([',', ' ']).filter_map(|n| n.trim().parse().ok()).collect();
        let p = Plan { ours: v["id"].as_str().is_some_and(|i| i.starts_with("crawlspace-")), storage: v["storage"].as_str().unwrap_or_default().into(), when: v["schedule"].as_str().unwrap_or_default().into(), all: on("all"), vmids: list("vmid"), but: list("exclude") };
        (p.all || !p.vmids.is_empty()).then_some(p)
    }

    pub fn has(&self, vmid: u32) -> bool {
        self.all && !self.but.contains(&vmid) || self.vmids.contains(&vmid)
    }

    /// After how many days without a new one something is wrong. Only what is surely each day is
    /// strict.
    fn late(&self) -> i64 {
        if self.ours || self.when.trim().len() == 5 && self.when.contains(':') { 2 } else { 32 }
    }
}

/// The backups of a Proxmox server or cluster, as read at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Board {
    /// The storages for backups that can be used now.
    pub stores: Vec<String>,
    /// Those that do not answer, so nobody knows what is on them.
    pub away: Vec<String>,
    /// The newest of each machine.
    pub last: BTreeMap<u32, Backup>,
    pub plans: Vec<Plan>,
    pub ended: BTreeMap<u32, Ended>,
    pub runs: Vec<Run>,
}

/// The newest backup of each machine or container.
pub fn newest(all: &[Value]) -> BTreeMap<u32, Backup> {
    let mut out: BTreeMap<u32, Backup> = BTreeMap::new();
    for v in all {
        let (Some(vmid), Some(id)) = (number(&v["vmid"]), v["volid"].as_str()) else { continue };
        let b = Backup { id: id.into(), at: v["ctime"].as_i64().unwrap_or(0), size: v["size"].as_u64().unwrap_or(0), protected: false };
        if out.get(&vmid).is_none_or(|o| o.at < b.at) {
            out.insert(vmid, b);
        }
    }
    out
}

impl Board {
    fn plan(&self, vmid: u32) -> Option<&Plan> {
        let mut all: Vec<&Plan> = self.plans.iter().filter(|p| p.has(vmid)).collect();
        all.sort_by_key(|p| (!p.ours, p.late()));
        all.first().copied()
    }

    pub fn run_of(&self, vmid: u32) -> Option<&Run> {
        self.runs.iter().find(|r| r.vmid() == Some(vmid))
    }

    /// Where a backup of this machine goes: where the others of it are.
    pub fn store_for(&self, vmid: u32) -> Option<String> {
        let before = [self.plan(vmid).map(|p| p.storage.as_str()), self.last.get(&vmid).and_then(|b| b.id.split(':').next())];
        before.into_iter().flatten().find(|s| self.stores.iter().any(|o| o == s)).map(String::from).or_else(|| self.stores.first().cloned())
    }
}

// ---------------------------------------------------------------- the page

/// A Proxmox server or cluster on the page.
pub struct Host<'a> {
    /// The connection.
    pub id: &'a str,
    pub name: &'a str,
    pub machines: &'a [Machine],
    /// None while it is asked. Else what there is, or why nobody knows.
    pub board: Option<Result<&'a Board, &'a str>>,
}

pub struct Page<'a> {
    pub hosts: &'a [Host<'a>],
    /// How many TrueNAS servers are connected, and whether one of them was not read yet.
    pub nas: usize,
    pub reading: bool,
    /// The address of the TrueNAS that has it, its short name, and the copy.
    pub copies: &'a [(&'a str, &'a str, &'a Copy)],
    /// There are datasets without a backup that can get one.
    pub more: bool,
    /// The keys of what is being started or stopped.
    pub starting: &'a [String],
    pub stopping: &'a [String],
    /// Those that went on after a stop.
    pub unstopped: &'a [String],
    /// Backups that the user stopped (Settings::stopped).
    pub stopped: &'a [String],
    pub now: DateTime<Local>,
}

/// "about 12 minutes left"
fn left(s: u64) -> String {
    match s.div_ceil(60) {
        0 | 1 => "less than a minute left".into(),
        m if m < 100 => format!("about {m} minutes left"),
        m => format!("about {} hours left", (m + 30) / 60),
    }
}

/// The line of a backup that Proxmox makes now. `name`: of the machine that it is at.
pub fn run_line(host: &str, r: &Run, name: Option<&str>, stopping: bool) -> Line {
    let key = format!("run {host}/{}", r.id);
    let n = &r.now;
    let amount = if n.total > 0 { format!("{}. ", of(n.done, n.total)) } else { String::new() };
    let rest = n.left.filter(|_| n.percent.is_some_and(|p| p < 100)).map(|s| format!("{}. ", upper(&left(s)))).unwrap_or_default();
    let sub = if n.waits { "It waits for another backup on this host".to_string() } else { format!("{amount}{rest}Started {} on {}", when(r.started), r.node) };
    let title = match (name, r.vmid()) {
        (Some(n), _) => n.to_string(),
        (None, Some(v)) => format!("VM {v}"),
        (None, None) => "Backup Job".into(),
    };
    let question = if r.only.is_some() { "Stop this backup? What it has made so far goes. The machine stays on, and older backups stay" } else { "Stop this job? The machines that come after this one are not backed up then. Older backups stay" };
    running(Line::progress(&key, ic::DESKTOP, title, sub, n.percent.map(|p| p as f32 / 100.0)), n.percent, n.waits, question, stopping)
}

fn copy_line(key: &str, on: &str, c: &Copy, stopping: bool, unstopped: bool) -> Option<Line> {
    let t = c.task.as_ref().filter(|t| t.went == Went::Running)?;
    let amount = if t.moved.total > 0 { format!("{}. ", t.moved.text()) } else { String::new() };
    let sub = format!("{amount}From {} on {} to {on}", t.source, t.host);
    let sub = if unstopped && !stopping { format!("It could not be stopped and goes on. {sub}") } else { sub };
    let l = Line::progress(&format!("stop {key}"), ic::SHARE, last(&t.source), sub, t.moved.percent.map(|p| p as f32 / 100.0));
    Some(running(l, t.moved.percent, false, "Stop copying now? The next backup copies what is missing then. Older versions stay", stopping)).map(|l| l.bad(unstopped && !stopping))
}

fn running(l: Line, percent: Option<u8>, waits: bool, question: &str, stopping: bool) -> Line {
    let word = match percent {
        _ if stopping => "Stopping…".into(),
        _ if waits => "Waiting".into(),
        Some(p) => format!("{p}%"),
        None => "Running".into(),
    };
    l.state(LOOK, word).act("Stop").ask(question, "Stop").off(stopping)
}

fn last(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// The line of a machine in the list.
fn machine(p: &Page, host: &str, b: &Board, m: &Machine) -> Line {
    let key = format!("vm {host}/{}", m.vmid);
    let plan = b.plan(m.vmid);
    let last = b.last.get(&m.vmid);
    let now = p.now.timestamp();
    let planned = match plan {
        Some(p) if p.ours => format!("Each night at {} to {}", p.when, p.storage),
        Some(p) => format!("By a job in Proxmox ({}) to {}", p.when, p.storage),
        None => String::new(),
    };
    let newest = match last {
        Some(l) => format!("Last {}, {}{}", when(l.at), size(l.size), if plan.is_none() { format!(" on {}", l.id.split(':').next().unwrap_or_default()) } else { String::new() }),
        None if !b.away.is_empty() => format!("{} does not answer, so nobody knows the last one", b.away.join(" and ")),
        None => "No backup yet".into(),
    };
    let mut sub = [planned, newest].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ");
    let starting = p.starting.contains(&key);
    let run = b.run_of(m.vmid);
    // (one that came after the failure counts)
    let failed = b.ended.get(&m.vmid).filter(|e| last.is_none_or(|l| l.at < e.at)).and_then(|e| Some((e, e.why.as_ref()?)));
    let stopped = failed.is_some_and(|(e, why)| p.stopped.contains(&e.id) || why.contains("interrupted by signal"));
    let days = last.map(|l| (now - l.at) / DAY);
    let (dot, word) = match (plan, days) {
        _ if run.is_some() => (LOOK, "Running".to_string()),
        _ if starting => (LOOK, "Starting…".into()),
        _ if stopped => {
            sub = format!("It was stopped {}. {sub}", when(failed.map_or(0, |f| f.0.at)));
            (IDLE, "Stopped".into())
        }
        _ if failed.is_some() => {
            let (e, why) = failed.unwrap();
            sub = format!("It failed {}: {}. {sub}", when(e.at), why.trim().trim_end_matches('.'));
            (BAD, "Failed".into())
        }
        (Some(p), Some(d)) if d >= p.late() => (BAD, format!("{d} days old")),
        (Some(_), Some(_)) => (GOOD, "Backed up".into()),
        (Some(_), None) if !b.away.is_empty() => (IDLE, "Not known".into()),
        (Some(_), None) => (IDLE, "Waiting".into()),
        (None, Some(_)) => (IDLE, "By hand".into()),
        (None, None) => (IDLE, "No backup".into()),
    };
    let mut l = Line::row(&key, ic::DESKTOP, &m.name, sub).state(dot, word).bad(dot == BAD);
    l.opens = !m.container;
    if !m.container && run.is_none() && !b.stores.is_empty() {
        l = l.act("Back Up Now").off(starting);
    }
    l
}

fn dataset(p: &Page, address: &str, on: &str, c: &Copy) -> Line {
    let key = format!("copy {address}/{}", c.id);
    let (went, word, about) = c.about(p.now);
    let dot = match went {
        Went::Good => GOOD,
        Went::Running => LOOK,
        Went::Bad => BAD,
        Went::Waiting | Went::Stopped | Went::Off => IDLE,
    };
    let about = if c.task.is_some() { format!("To {on}. {about}") } else { format!("On {on}. {about}") };
    let word = if p.starting.contains(&key) { "Starting…" } else if went == Went::Running { "Running" } else { word };
    let l = Line::row(&key, ic::SHARE, c.task.as_ref().map_or(c.name(), |t| last(&t.source)), about.trim_end_matches('.')).state(dot, word).bad(dot == BAD).opens();
    if c.task.as_ref().is_some_and(|t| !t.off) && went != Went::Running { l.act("Back Up Now").off(p.starting.contains(&key)) } else { l }
}

/// What runs now, each with its Stop.
pub fn runs(p: &Page) -> Vec<Line> {
    let mut runs: Vec<Line> = p.copies.iter().filter_map(|(a, on, c)| {
        let key = format!("copy {a}/{}", c.id);
        copy_line(&key, on, c, p.stopping.contains(&format!("stop {key}")), p.unstopped.contains(&format!("stop {key}")))
    }).collect();
    for h in p.hosts {
        let Some(Ok(b)) = h.board else { continue };
        for r in &b.runs {
            let name = r.vmid().and_then(|v| h.machines.iter().find(|m| m.vmid == v)).map(|m| m.name.as_str());
            runs.push(run_line(h.id, r, name, p.stopping.contains(&format!("run {}/{}", h.id, r.id))));
        }
    }
    runs
}

/// The rows that the search and Show leave, below the headings that they belong to.
fn arranged(rows: Vec<(String, Line, i64)>, find: &str, o: &mut Order) -> BTreeMap<String, Vec<Line>> {
    let find = find.trim().to_lowercase();
    let all = rows
        .iter()
        .map(|(below, l, last)| {
            let name = l.title.to_lowercase();
            One {
                key: l.key.clone(),
                found: name.contains(&find) || l.sub.to_lowercase().contains(&find),
                fits: match o.filter() {
                    "Needs a Look" => l.state == BAD,
                    "No Backup" => l.state_text == "No backup",
                    _ => true,
                },
                rank: match o.sort() {
                    // (the ones to look at come first)
                    "State" => ([BAD, LOOK, IDLE, GOOD].iter().position(|s| *s == l.state).unwrap_or(4) as i64, name),
                    // (the oldest first, as that is what one looks for)
                    "Last Backup" => (*last, name),
                    _ => (0, name),
                },
                group: (0, below.clone()),
                unread: false,
            }
        })
        .collect();
    let mut rows: Vec<Option<Line>> = rows.into_iter().map(|r| Some(r.1)).collect();
    o.place(all).into_iter().map(|g| (g.title, g.rows.into_iter().filter_map(|i| rows[i].take()).collect())).collect()
}

/// The page Backups.
pub fn page(p: &Page, find: &str, o: &mut Order) -> Sheet {
    let mut l = vec![];
    // (with the heading that each is below, and when its last backup was)
    let mut rows: Vec<(String, Line, i64)> = p.copies.iter().map(|(a, on, c)| (String::new(), dataset(p, a, on, c), c.task.as_ref().and_then(|t| t.at).unwrap_or(0) / 1000)).collect();
    for h in p.hosts {
        let Some(Ok(b)) = h.board else { continue };
        // (without a place, only what there is already is worth a line)
        let all = h.machines.iter().filter(|m| !b.stores.is_empty() && !m.container || b.last.contains_key(&m.vmid) || b.plan(m.vmid).is_some());
        rows.extend(all.map(|m| (h.id.to_string(), machine(p, h.id, b, m), b.last.get(&m.vmid).map_or(0, |l| l.at))));
    }
    let bad = rows.iter().filter(|r| r.1.state == BAD).count();
    let had: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let mut rows = arranged(rows, find, o);
    let mut below = |l: &mut Vec<Line>, id: &str| match rows.remove(id) {
        Some(all) => l.extend(all),
        None if had.iter().any(|h| h == id) => l.push(Line::hint(&format!("fits {id}"), "Nothing here fits.")),
        None => {}
    };
    section(&mut l, "Running Now", "");
    let mut runs = runs(p);
    let running = runs.len();
    if runs.is_empty() {
        runs.push(Line::row("nothing", ic::CHECK, "Nothing Is Running", "A backup shows here how far it is, and can be stopped"));
    }
    l.extend(runs);

    section(&mut l, "Datasets", "Copies on another TrueNAS, which nobody can change");
    if p.more {
        l.last_mut().unwrap().action = "Add".into();
    }
    if p.copies.is_empty() {
        let (title, sub) = match p.nas {
            0 => ("No TrueNAS Yet", "Connect two on the Connections page to copy datasets from one to the other"),
            1 => ("No Second TrueNAS", "Connect another one on the Connections page to copy datasets to it"),
            _ if p.reading => ("Asking the TrueNAS Servers…", ""),
            _ => ("No Backups Yet", "Press Add to pick a dataset that is copied each night"),
        };
        l.push(Line::row("no copies", ic::SHARE, title, sub));
    }
    below(&mut l, "");

    for h in p.hosts {
        let at = l.len() + 1;
        section(&mut l, if p.hosts.len() > 1 { h.name } else { "Machines" }, "");
        // (a server can be called like another section)
        l[at - 1].key = format!("gap {}", h.id);
        l[at].key = format!("machines {}", h.id);
        if p.hosts.len() > 1 {
            l[at].title = format!("Machines on {}", h.name);
        }
        let b = match h.board {
            None => {
                l.push(Line::row(&format!("asking {}", h.id), ic::CLOCK, "Asking Proxmox…", ""));
                continue;
            }
            Some(Err(why)) => {
                l.push(Line::row(&format!("asking {}", h.id), ic::WARNING, "Proxmox Did Not Answer", why.trim_end_matches('.')).bad(true));
                continue;
            }
            Some(Ok(b)) => b,
        };
        if b.stores.is_empty() {
            l.push(if b.away.is_empty() {
                Line::row(&format!("no store {}", h.id), ic::SHIELD, "No Place for Backups Yet", "Add a storage for backups in Proxmox, such as your backup server, and it appears here")
            } else {
                Line::row(&format!("no store {}", h.id), ic::WARNING, format!("{} Does Not Answer", b.away.join(" and ")), "Proxmox can’t reach this storage for backups now").bad(true)
            });
        } else {
            l[at].sub = format!("To {}", b.stores.join(" and "));
        }
        below(&mut l, h.id);
    }
    let (state, text) = match (bad, running) {
        (0, 0) => (GOOD, "No problem".to_string()),
        (0, n) => (LOOK, format!("{n} running")),
        (1, _) => (BAD, "1 problem".into()),
        (n, _) => (BAD, format!("{n} problems")),
    };
    Sheet { title: "Backups".into(), state, state_text: text, tools: vec!["Check Now".into()], lines: l, ..Default::default() }
}

/// The datasets that have no backup yet, to pick one. Each: its key, name, and a line about it.
pub fn pick(all: &[(String, String, String)]) -> Sheet {
    let mut l = vec![Line::hint("how", "Pick a dataset. The next page asks where its copies go and when.")];
    if all.is_empty() {
        l.push(Line::row("none", ic::CHECK, "All Have a Backup", "Encrypted datasets and those that are locked can’t get one here"));
    }
    l.extend(all.iter().map(|(key, name, about)| Line::row(&format!("add {key}"), ic::STORAGE, name, about).opens()));
    Sheet { title: "Add a Dataset".into(), lines: l, ..Default::default() }
}

/// The demo: what runs on the first host, and what there is on both.
pub fn demo(host: &str, now: i64) -> Board {
    let night = now - now.rem_euclid(DAY) - DAY + 2 * 3600 + 240;
    let b = |at: i64, gb: u64| Backup { id: format!("backup-server:backup/{at}"), at, size: gb << 30, protected: false };
    let plan = |vmid| Plan { ours: true, storage: "backup-server".into(), when: "03:00".into(), vmids: vec![vmid], ..Default::default() };
    let mut out = Board { stores: vec!["backup-server".into()], last: [(101, b(night, 21))].into(), plans: vec![plan(101), plan(102)], ..Default::default() };
    if host == "attic" {
        out.last.insert(102, b(night + 400, 6));
        out.last.insert(104, b(night - 20 * DAY, 48));
        out.runs.push(Run { node: "pve".into(), id: demo_id("pve", 102), only: Some(102), started: now - 130, now: Progress { vmid: Some(102), percent: Some(20), done: 32 << 30, total: 160 << 30, left: Some(520), ..Default::default() } });
    } else {
        out.ended.insert(102, Ended { id: "x".into(), at: night + 500, why: Some("backup-server has no space left".into()) });
        out.last.insert(102, b(night - 3 * DAY, 9));
    }
    out
}

pub fn demo_id(node: &str, vmid: u32) -> String {
    format!("UPID:{node}:0012AB34:0A1B2C3D:6776F0A0:vzdump:{vmid}:root@pam:")
}

impl Run {
    /// The demo: a bit further. False: it is through.
    pub fn demo_step(&mut self) -> bool {
        let n = &mut self.now;
        let p = (n.percent.unwrap_or(0) + 1).min(100);
        n.total = n.total.max(64 << 30);
        (n.percent, n.done, n.left) = (Some(p), n.total / 100 * p as u64, Some((100 - p as u64) * 7));
        p < 100
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::copies::{Moved, Task};
    use serde_json::json;

    fn log(lines: &[&str]) -> Progress {
        let mut p = Progress::default();
        lines.iter().for_each(|l| p.read(l));
        p
    }

    #[test]
    fn reads_the_log_of_a_backup() {
        let start = ["INFO: starting new backup job: vzdump 101 102 --storage pbs --mode snapshot", "INFO: Starting Backup of VM 101 (qemu)", "INFO: VM Name: files", "INFO: include disk 'scsi0' 'local-lvm:vm-101-disk-0' 32G"];
        assert_eq!(log(&start), Progress { vmid: Some(101), ..Default::default() });
        let at = |more: &str| log(&[&start[..], &[more]].concat());
        let p = at("INFO:  25% (8.0 GiB of 32.0 GiB) in 1m 30s, read: 375.9 MiB/s, write: 180.5 MiB/s");
        assert_eq!(p, Progress { vmid: Some(101), percent: Some(25), done: 8 << 30, total: 32 << 30, left: Some(270), ..Default::default() });
        // (the first seconds, and a backup that only takes what changed)
        assert_eq!(at("INFO:   3% (1.1 GiB of 32.0 GiB) in 3s, read: 375.9 MiB/s, write: 180.5 MiB/s").left, None);
        assert_eq!(at("INFO:  50% (512.0 MiB of 1.0 GiB) in 12s, read: 40 MiB/s, write: 40 MiB/s").percent, Some(50));
        // the next machine begins anew
        let next = log(&["INFO: Starting Backup of VM 101 (qemu)", "INFO: 100% (32.0 GiB of 32.0 GiB) in 2m 3s, read: 1 MiB/s, write: 1 MiB/s", "INFO: Finished Backup of VM 101 (00:02:10)", "INFO: Starting Backup of VM 102 (qemu)"]);
        assert_eq!((next.vmid, next.percent), (Some(102), None));
        assert!(log(&["INFO: trying to get global lock - waiting..."]).waits);
        assert!(!log(&["INFO: trying to get global lock - waiting...", "INFO: got global lock"]).waits);
        for odd in ["", "x", "INFO:", "INFO: 1% (x of y) in", "INFO: %  (", "ERROR: 5% (1 GiB of 2 GiB) in 3s", "INFO: 999% (1.0 GiB of 2.0 GiB) in 3s"] {
            assert_eq!(log(&[odd]), Progress::default(), "{odd}");
        }
    }

    #[test]
    fn tasks_and_jobs() {
        let t = |id: &str, vm: &str, end: Value, status: &str| json!({ "type": "vzdump", "upid": id, "node": "a", "id": vm, "starttime": 5, "endtime": end, "status": status });
        let all = [t("1", "101", Value::Null, "RUNNING"), t("2", "", Value::Null, ""), t("3", "102", json!(9), "OK"), t("4", "102", json!(20), "job errors"), t("5", "103", json!(9), "WARNINGS: 1"), t("6", "", json!(9), "job errors"), json!({ "type": "qmstart", "upid": "7", "node": "a", "id": "101" })];
        assert_eq!(all.iter().filter_map(Run::read).map(|r| (r.id, r.only)).collect::<Vec<_>>(), [("1".to_string(), Some(101)), ("2".into(), None)]);
        let e = ended(&all);
        assert_eq!((e[&102].why.as_deref(), &e[&103].why, e.len()), (Some("job errors"), &None, 2));
        let p = |v: Value| Plan::read(&v);
        let ours = p(json!({ "id": "crawlspace-101", "enabled": 1, "vmid": "101", "storage": "pbs", "schedule": "03:00" })).unwrap();
        assert!(ours.ours && ours.has(101) && !ours.has(102) && ours.late() == 2);
        let all = p(json!({ "id": "backup-1", "all": 1, "exclude": "102,103", "schedule": "sat 18:15" })).unwrap();
        assert!(all.has(101) && !all.has(103) && !all.ours && all.late() > 7);
        assert!(p(json!({ "vmid": "1", "enabled": 0 })).is_none() && p(json!({ "pool": "x" })).is_none());
    }

    fn copy(went: Went, percent: Option<u8>) -> Copy {
        Copy { id: "pool/backups/nas-photos".into(), path: "/mnt/x".into(), used: 5 << 30, task: Some(Task { id: 1, source: "tank/photos".into(), host: "nas.lan".into(), days: 30, hour: 2, went, at: Some(Local::now().timestamp_millis()), whole: true, moved: Moved { percent, sent: 12 << 30, total: 48 << 30 }, ..Default::default() }), ..Default::default() }
    }

    fn line<'a>(s: &'a Sheet, key: &str) -> &'a Line {
        s.lines.iter().find(|l| l.key == key).unwrap_or_else(|| panic!("{key} in {:#?}", s.lines.iter().map(|l| &l.key).collect::<Vec<_>>()))
    }

    fn shown<'a>(board: &'a Board, machines: &'a [Machine], copies: &'a [(&'a str, &'a str, &'a Copy)], stopping: &'a [String], stopped: &'a [String]) -> Sheet {
        page(&Page { hosts: &[Host { id: "attic", name: "Attic", machines, board: Some(Ok(board)) }], nas: 2, reading: false, copies, more: true, starting: &[], stopping, unstopped: &[], stopped, now: Local::now() }, "", &mut Order::new(&super::super::arrange::BACKUPS))
    }

    #[test]
    fn what_runs_can_be_stopped() {
        let now = Local::now().timestamp();
        let hosts = super::super::machines::demo();
        let (b, c) = (demo("attic", now), copy(Went::Running, Some(25)));
        let copies = [("nas-2.lan", "nas-2", &c)];
        let s = shown(&b, &hosts[0].reading.machines, &copies, &[], &[]);
        assert_eq!((s.state, s.state_text.as_str()), (LOOK, "2 running"));
        let l = line(&s, "stop copy nas-2.lan/pool/backups/nas-photos");
        assert_eq!((l.action.as_str(), l.state_text.as_str(), l.meters[0].part, l.question.is_empty()), ("Stop", "25%", 0.25, false));
        let key = format!("run attic/{}", demo_id("pve", 102));
        let l = line(&s, &key);
        assert_eq!((l.title.as_str(), l.state_text.as_str(), l.off), ("home-assistant", "20%", false));
        assert!(l.sub.starts_with("32 of 160 GB. About 9 minutes left. Started "), "{}", l.sub);
        // it runs, so its own line can't start another one
        assert_eq!((line(&s, "vm attic/102").action.as_str(), line(&s, "vm attic/101").action.as_str()), ("", "Back Up Now"));
        assert_eq!((line(&s, "vm attic/101").state_text.as_str(), line(&s, "vm attic/104").state_text.as_str(), line(&s, "vm attic/103").state_text.as_str()), ("Backed up", "By hand", "No backup"));
        let s = shown(&b, &hosts[0].reading.machines, &copies, &[key.clone()], &[]);
        assert!(line(&s, &key).off && line(&s, &key).state_text == "Stopping…");
        // each line has a key of its own
        let mut keys: Vec<&String> = s.lines.iter().map(|l| &l.key).collect();
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }

    #[test]
    fn a_failure_is_told_and_a_stop_is_none() {
        let now = Local::now().timestamp();
        let hosts = super::super::machines::demo();
        let b = demo("basement", now);
        let s = shown(&b, &hosts[1].reading.machines, &[], &[], &[]);
        assert_eq!((s.state, s.state_text.as_str()), (BAD, "1 problem"));
        assert!(line(&s, "vm attic/102").sub.contains("backup-server has no space left. Each night at 03:00"));
        assert_eq!(line(&s, "nothing").title, "Nothing Is Running");
        let s = shown(&b, &hosts[1].reading.machines, &[], &[], &["x".to_string()]);
        assert_eq!((s.state, line(&s, "vm attic/102").state_text.as_str()), (GOOD, "Stopped"));
        // a storage that is away is no proof that there is no backup
        let away = Board { away: vec!["pbs".into()], plans: b.plans.clone(), ..Default::default() };
        let s = shown(&away, &hosts[1].reading.machines, &[], &[], &[]);
        assert!(line(&s, "no store attic").title == "pbs Does Not Answer" && line(&s, "vm attic/101").state_text == "Not known");
        assert_eq!(b.store_for(101).as_deref(), Some("backup-server"));
        assert_eq!(away.store_for(101), None);
    }
}
