//! The page with all backups: the copies of datasets and those of machines, what runs now and how
//! far it is. What a running backup of Proxmox says in its log is read here, too.

use super::watch::{Item, Place, State as Is};
use super::copies::{Copy, Went};
use super::hardware::Backup;
use super::machines::{size, Machine};
use super::pages::{count, of};
use super::table::{bar, btn, buttons, cell, col, dim, row, state, Btn, Cell, Col, List, Pick, Row, View};
use super::sheet::{day, ic, upper, when, Line, BAD, GOOD, IDLE, LOOK};
use chrono::{DateTime, Local, TimeZone};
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
    /// For how long it keeps them, if it says so.
    pub days: Option<u32>,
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
        let p = Plan { ours: v["id"].as_str().is_some_and(|i| i.starts_with("crawlspace-")), storage: v["storage"].as_str().unwrap_or_default().into(), when: v["schedule"].as_str().unwrap_or_default().into(), days: super::hardware::kept_days(v), all: on("all"), vmids: list("vmid"), but: list("exclude") };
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

/// A dataset that is no copy.
pub struct Set<'a> {
    /// Its TrueNAS, by its address.
    pub nas: &'a str,
    pub id: &'a str,
    /// It gets a snapshot each night, and when it got the last one, in seconds.
    pub nightly: bool,
    pub taken: Option<i64>,
    pub locked: bool,
}

pub struct Page<'a> {
    pub hosts: &'a [Host<'a>],
    pub sets: &'a [Set<'a>],
    /// How many TrueNAS servers are connected, and whether one of them was not read yet.
    pub nas: usize,
    pub reading: bool,
    /// The address of the TrueNAS that has it, its short name, and the copy.
    pub copies: &'a [(&'a str, &'a str, &'a Copy)],
    /// The keys of what is being started or stopped.
    pub starting: &'a [String],
    pub stopping: &'a [String],
    /// Those that went on after a stop.
    pub unstopped: &'a [String],
    /// Backups that the user stopped (Settings::stopped).
    pub stopped: &'a [String],
    /// What snapshots of ended backups hold: how many bytes, and how many there are.
    pub left: (u64, usize),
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

fn last(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

fn short(address: &str) -> &str {
    address.split('.').next().unwrap_or(address)
}

/// "Today 02:15", or only the day when it is longer ago: for a narrow column.
fn at(seconds: i64, now: DateTime<Local>) -> Cell {
    let t = upper(&when(seconds));
    let days = Local.timestamp_opt(seconds, 0).single().map_or(0, |t| (now.date_naive() - t.date_naive()).num_days());
    dim(if days > 1 { day(seconds) } else { t }).by(-seconds as f64)
}

fn never() -> Cell {
    dim("").by(f64::MAX)
}

/// A backup that Proxmox makes now: how much of it is done.
fn progress(n: &Progress, stopping: bool) -> Cell {
    match n.percent {
        _ if stopping => state(LOOK, "Stopping…"),
        _ if n.waits => state(LOOK, "Waiting"),
        Some(p) => bar(if n.total > 0 { of(n.done, n.total) } else { format!("{p}%") }, p as f32 / 100.0, false),
        None => state(LOOK, "Running"),
    }
}

const STOP_COPY: &str = "Stop this backup? What was sent is kept, and the next one goes on from there.";

fn stop_run(r: &Run) -> &'static str {
    if r.only.is_some() { "Stop this backup? What it has made so far goes. The machine stays on, and older backups stay." } else { "Stop this job? The machines that come after this one are not backed up then. Older backups stay." }
}

pub const SETS: &str = "backups of datasets";
pub const MACHINES: &str = "backups of machines";

fn cols(name: &'static str) -> Vec<Col> {
    vec![col(name, 0), col("Back Up To", 100).wide(), if name == "Dataset" { col("Last Snapshot", 104).wide() } else { col("Size", 70).right().wide() }, col("Last Backup", 104), col("State", 130), col("", 142).right()]
}

fn dataset(p: &Page, address: &str, on: &str, c: &Copy, set: Option<&Set>) -> Row {
    let key = format!("copy {address}/{}", c.id);
    let (Some(t), name) = (&c.task, c.task.as_ref().map_or(c.name(), |t| last(&t.source))) else {
        let word = if c.empty { "Not complete" } else { "Ended" };
        return row(&key, format!("{} on {on}", c.name()), vec![cell(c.name()).icon(ic::SHARE), dim(on), never(), never(), state(IDLE, word), buttons([btn("Resume").off(c.empty && p.nas < 2)])]).opens().chip("Ended", true);
    };
    let stopping = p.stopping.contains(&format!("stop {key}"));
    let starting = p.starting.contains(&key);
    let (now, acts) = match t.went {
        _ if stopping => (state(LOOK, "Stopping…"), vec![]),
        _ if starting => (state(LOOK, "Starting…"), vec![]),
        Went::Running => {
            let m = &t.moved;
            let text = if m.total > 0 { m.text() } else { m.percent.map_or("Running".into(), |p| format!("{p}%")) };
            let now = m.percent.map_or(state(LOOK, "Running"), |p| bar(text, p as f32 / 100.0, false));
            (if p.unstopped.contains(&format!("stop {key}")) { state(BAD, "Could not be stopped") } else { now }, vec![btn("Stop").ask(STOP_COPY, "Stop"), btn("Pause")])
        }
        Went::Good => (state(GOOD, "Up to date"), vec![btn("Back Up Now")]),
        Went::Bad => (state(BAD, "Failed"), vec![btn("Log"), btn("Try Again")]),
        Went::Waiting => (state(IDLE, "Waiting"), vec![btn("Back Up Now")]),
        Went::Stopped => (state(IDLE, t.moved.percent.map_or("Stopped".into(), |p| format!("Stopped at {p}%"))), vec![btn("Resume")]),
        Went::Off => (state(LOOK, t.moved.percent.filter(|p| *p < 100).map_or("Paused".into(), |p| format!("Paused at {p}%"))), vec![btn("Resume")]),
    };
    let taken = set.and_then(|s| s.taken);
    row(&key, format!("{name} on {}", short(&t.host)), vec![cell(name).icon(ic::SHARE), dim(on), taken.map_or(never(), |t| at(t, p.now)), t.at.map_or(never(), |t| at(t / 1000, p.now)), now, buttons(acts)])
        .opens()
        .picks(set.is_some())
        .chip("Problems", t.went == Went::Bad)
        .chip("Running", t.went == Went::Running)
        .chip("Paused", t.went == Went::Off)
}

/// The tab Datasets. `picks` and `bulk`: what can be done with several.
pub fn datasets(p: &Page, picks: Vec<Pick>, bulk: Vec<Btn>, v: &mut View) -> Vec<Line> {
    let set_of = |c: &Copy| {
        let t = c.task.as_ref()?;
        p.sets.iter().find(|s| s.id == t.source && s.nas.split(':').next().unwrap_or_default().eq_ignore_ascii_case(&t.host))
    };
    let mut rows: Vec<Row> = p.copies.iter().map(|(a, on, c)| dataset(p, a, on, c, set_of(c))).collect();
    let has = |s: &Set| p.copies.iter().any(|(_, _, c)| set_of(c).is_some_and(|o| o.nas == s.nas && o.id == s.id));
    // (two servers can have a dataset of one name)
    let twice = |s: &Set| p.sets.iter().filter(|o| last(o.id) == last(s.id)).count() > 1;
    rows.extend(p.sets.iter().filter(|s| !has(s)).map(|s| {
        let word = if s.locked { "Locked" } else if s.nightly { "Snapshots only" } else { "Off" };
        row(format!("set {}/{}", s.nas, s.id), format!("{} on {}", last(s.id), short(s.nas)), vec![cell(if twice(s) { format!("{} on {}", last(s.id), short(s.nas)) } else { last(s.id).to_string() }).icon(ic::SHARE), dim(""), s.taken.map_or(never(), |t| at(t, p.now)), never(), state(IDLE, word), Cell::default()])
            .opens()
            .picks(!s.locked)
            .chip("No Backup", true)
    }));
    let empty = match p.nas {
        0 => ("No TrueNAS Yet".to_string(), "Connect one, and its datasets appear here".to_string()),
        _ if p.reading => ("Asking the TrueNAS servers…".into(), String::new()),
        _ => ("No Datasets Yet".into(), "Add one under Storage".into()),
    };
    let mut l = List {
        key: SETS,
        cols: cols("Dataset"),
        chips: vec![("Problems", Some(BAD)), ("Running", Some(LOOK)), ("Paused", Some(LOOK)), ("No Backup", None), ("Ended", None)],
        rows,
        picks,
        bulk,
        empty,
        ..Default::default()
    }
    .lines(v);
    if p.left.1 > 0 {
        l.push(Line::gap("before left"));
        let mut r = Line::row("left", ic::CAMERA, format!("Leftover snapshots: {}", size(p.left.0)), "From ended backups. What they need to resume stays").act("Clean Up");
        r.other = "Show".into();
        r.question = format!("Delete {} that no backup needs any more? This frees {}.", count(p.left.1, "snapshot", "snapshots"), size(p.left.0));
        r.yes = "Delete".into();
        l.push(r);
    }
    l
}

fn machine(p: &Page, host: &str, b: &Board, m: &Machine) -> Row {
    let key = format!("vm {host}/{}", m.vmid);
    let plan = b.plan(m.vmid);
    let last = b.last.get(&m.vmid);
    let to = plan.map(|p| p.storage.as_str()).or(last.and_then(|l| l.id.split(':').next())).unwrap_or_default();
    let run = b.run_of(m.vmid);
    // (one that came after the failure counts)
    let failed = b.ended.get(&m.vmid).filter(|e| last.is_none_or(|l| l.at < e.at)).and_then(|e| Some((e, e.why.as_ref()?)));
    let stopped = failed.is_some_and(|(e, why)| p.stopped.contains(&e.id) || why.contains("interrupted by signal"));
    let days = last.map(|l| (p.now.timestamp() - l.at) / DAY);
    let starting = p.starting.contains(&key);
    let now = match (plan, days) {
        _ if run.is_some() => progress(&run.unwrap().now, run.is_some_and(|r| p.stopping.contains(&format!("run {host}/{}", r.id)))),
        _ if starting => state(LOOK, "Starting…"),
        _ if stopped => state(IDLE, "Stopped"),
        _ if failed.is_some() => state(BAD, "Failed"),
        (Some(p), Some(d)) if d >= p.late() => state(BAD, format!("{d} days old")),
        (Some(_), Some(_)) => state(GOOD, "Up to date"),
        (Some(_), None) if !b.away.is_empty() => state(IDLE, "Not known"),
        (Some(_), None) => state(IDLE, "Waiting"),
        (None, Some(_)) => state(IDLE, "By hand"),
        (None, None) => state(IDLE, "Off"),
    };
    let bad = now.dot == Some(BAD);
    let mut acts = vec![];
    match run {
        Some(r) => acts.push(btn("Stop").ask(stop_run(r), "Stop").off(p.stopping.contains(&format!("run {host}/{}", r.id)))),
        None if m.container || b.stores.is_empty() => {}
        None => acts.push(btn(if bad && failed.is_some() && !stopped { "Try Again" } else { "Back Up Now" }).off(starting)),
    }
    let mut r = row(&key, &m.name, vec![cell(&m.name).icon(ic::DESKTOP), dim(to), last.map_or(dim("").by(0.0), |l| dim(size(l.size)).by(l.size as f64)), last.map_or(never(), |l| at(l.at, p.now)), now, buttons(acts)])
        .below(format!("host {host}"))
        .picks(!m.container && !b.stores.is_empty())
        .chip("Problems", bad)
        .chip("Running", run.is_some())
        .chip("No Backup", plan.is_none());
    r.opens = !m.container;
    r
}

/// The tab Machines.
pub fn machines(p: &Page, bulk: Vec<Btn>, v: &mut View) -> Vec<Line> {
    let (mut heads, mut rows) = (vec![], vec![]);
    for h in p.hosts {
        let (word, all) = match h.board {
            None => (state(LOOK, "Connecting…"), vec![]),
            Some(Err(_)) => (state(BAD, "Not connected"), vec![]),
            Some(Ok(b)) => {
                let word = if !b.stores.is_empty() { Cell::default() } else if b.away.is_empty() { state(IDLE, "No storage") } else { state(BAD, "Storage is away") };
                (word, h.machines.iter().map(|m| machine(p, h.id, b, m)).collect())
            }
        };
        heads.push(row(format!("host {}", h.id), h.name, vec![cell(h.name).icon(ic::SERVER).bold(), Cell::default(), Cell::default(), Cell::default(), word, Cell::default()]));
        rows.extend(all);
    }
    let none = p.hosts.iter().any(|h| matches!(h.board, Some(Ok(b)) if b.stores.is_empty() && b.away.is_empty()));
    let mut l = List {
        key: MACHINES,
        cols: cols("Machine"),
        chips: vec![("Problems", Some(BAD)), ("Running", Some(LOOK)), ("No Backup", None)],
        group: "Host",
        heads,
        rows,
        bulk,
        empty: ("No Proxmox Host Yet".into(), "Connect one, and its machines appear here".into()),
        ..Default::default()
    }
    .lines(v);
    if none {
        l.push(Line::hint("no store", "Add a storage for backups in Proxmox, such as a backup server, and it appears here."));
    }
    l
}

/// The backups of machines that failed or are old, to watch like all other problems.
pub fn watch(p: &Page) -> Vec<Item> {
    let mut all = vec![];
    for h in p.hosts {
        let Some(Ok(b)) = h.board else { continue };
        for m in h.machines {
            let r = machine(p, h.id, b, m);
            let bad = r.chips.contains(&"Problems");
            let (what, title) = match r.cells.iter().find(|c| c.dot.is_some()).map(|c| c.text.as_str()) {
                Some("Failed") => ("failed", format!("The backup of {} failed", m.name)),
                Some(old) if bad => ("old", format!("The backup of {} is {old}", m.name)),
                _ => ("old", String::new()),
            };
            let text = b.ended.get(&m.vmid).and_then(|e| e.why.clone()).filter(|_| what == "failed").unwrap_or_else(|| "No newer one ran since then.".into());
            let key = format!("{}/{}", h.id, m.vmid);
            let state = if bad { Is::Bad } else if b.plan(m.vmid).is_some() || b.last.contains_key(&m.vmid) { Is::Fine } else { continue };
            all.push(Item { key: format!("backup {key}"), state, title, on: h.name.into(), text, place: Place::Backup(key), action: "", marks: super::watch::mark(what) });
        }
    }
    all
}

/// What runs now, for Overview and Activity. Each row: what it is, how far, when it began, Stop.
pub fn runs(p: &Page) -> Vec<Row> {
    let line = |key: String, name: String, now: Cell, began: String, ask: &str, stopping: bool| row(key, &name, vec![cell(format!("Backup of {name}")).icon(ic::SHIELD), now, dim(began), buttons([btn("Stop").ask(ask, "Stop").off(stopping)])]);
    let mut out: Vec<Row> = vec![];
    for (a, on, c) in p.copies {
        let Some(t) = c.task.as_ref().filter(|t| t.went == Went::Running) else { continue };
        let key = format!("stop copy {a}/{}", c.id);
        let stopping = p.stopping.contains(&key);
        let now = match t.moved.percent {
            _ if stopping => state(LOOK, "Stopping…"),
            _ if p.unstopped.contains(&key) => state(BAD, "It could not be stopped and goes on"),
            Some(n) => bar(if t.moved.total > 0 { format!("{} to {on}", t.moved.text()) } else { format!("{n}% to {on}") }, n as f32 / 100.0, false),
            None => state(LOOK, format!("To {on}")),
        };
        out.push(line(key, last(&t.source).into(), now, String::new(), STOP_COPY, stopping));
    }
    for h in p.hosts {
        let Some(Ok(b)) = h.board else { continue };
        for r in &b.runs {
            let name = r.vmid().map_or("several machines".into(), |v| h.machines.iter().find(|m| m.vmid == v).map_or(format!("VM {v}"), |m| m.name.clone()));
            let key = format!("run {}/{}", h.id, r.id);
            let stopping = p.stopping.contains(&key);
            let mut now = progress(&r.now, stopping);
            if let Some(s) = r.now.left.filter(|_| now.part.is_some() && r.now.percent.is_some_and(|p| p < 100)) {
                now.text += &format!(", {}", left(s));
            }
            out.push(line(key, name, now, format!("Started {}", Local.timestamp_opt(r.started, 0).single().map_or(String::new(), |t| t.format("%H:%M").to_string())), stop_run(r), stopping));
        }
    }
    out
}

/// The table of what runs now.
pub fn running(rows: Vec<Row>) -> Line {
    super::table::plain("running", vec![col("", 210), col("", 0), col("", 100).wide(), col("", 70).right()], rows)
}

/// The demo: what runs on the first host, and what there is on both.
pub fn demo(host: &str, now: i64) -> Board {
    let night = now - now.rem_euclid(DAY) - DAY + 2 * 3600 + 240;
    let b = |at: i64, gb: u64| Backup { id: format!("backup-server:backup/{at}"), at, size: gb << 30, protected: false };
    let plan = |vmid| Plan { ours: true, storage: "backup-server".into(), when: "02:30".into(), days: Some(30), vmids: vec![vmid], ..Default::default() };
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

impl Board {
    /// The demo: this machine is backed up each night to there, or not any more.
    pub fn demo_plan(&mut self, vmid: u32, to: Option<&str>, hour: u32, days: u32) {
        self.plans.retain(|p| p.vmids != [vmid]);
        self.plans.extend(to.map(|to| Plan { ours: true, storage: to.into(), when: format!("{hour:02}:30"), days: Some(days), vmids: vec![vmid], ..Default::default() }));
    }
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

    fn find<'a>(l: &'a [Line], key: &str) -> &'a Row {
        l.iter().filter_map(|l| l.table.as_ref()).flat_map(|t| &t.rows).find(|r| r.key == key).unwrap_or_else(|| panic!("no {key}"))
    }

    fn acts(r: &Row) -> Vec<&str> {
        r.cells.iter().flat_map(|c| &c.buttons).filter(|b| !b.off).map(|b| b.text.as_str()).collect()
    }

    fn with<R>(board: &Board, machines: &[Machine], copies: &[(&str, &str, &Copy)], sets: &[Set], stopping: &[String], stopped: &[String], make: impl Fn(&Page) -> R) -> R {
        make(&Page { hosts: &[Host { id: "attic", name: "Attic", machines, board: Some(Ok(board)) }], sets, nas: 2, reading: false, copies, starting: &[], stopping, unstopped: &[], stopped, left: (0, 0), now: Local::now() })
    }

    #[test]
    fn what_runs_can_be_stopped() {
        let hosts = super::super::machines::demo();
        let (b, c) = (demo("attic", Local::now().timestamp()), copy(Went::Running, Some(25)));
        let vms = &hosts[0].reading.machines;
        let copies = [("nas-2.lan", "nas-2", &c)];
        let all = with(&b, vms, &copies, &[], &[], &[], runs);
        assert_eq!(all.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["stop copy nas-2.lan/pool/backups/nas-photos", &format!("run attic/{}", demo_id("pve", 102))]);
        assert_eq!((all[0].cells[1].part, acts(&all[0])), (Some(0.25), vec!["Stop"]));
        assert!(all[1].cells[1].text.starts_with("32 of 160 GB, about 9 minutes left"), "{}", all[1].cells[1].text);
        let l = with(&b, vms, &copies, &[], &[], &[], |p| machines(p, vec![], &mut View::default()));
        // it runs, so its own row can't start another one
        assert_eq!((acts(find(&l, "vm attic/102")), acts(find(&l, "vm attic/101"))), (vec!["Stop"], vec!["Back Up Now"]));
        assert_eq!(["101", "104", "103"].map(|n| find(&l, &format!("vm attic/{n}")).cells[4].text.clone()), ["Up to date", "By hand", "Off"]);
        let stopping = [all[1].key.clone()];
        let all = with(&b, vms, &copies, &[], &stopping, &[], runs);
        assert!(acts(&all[1]).is_empty() && all[1].cells[1].text == "Stopping…");
    }

    #[test]
    fn each_dataset_is_there_once() {
        let b = Board::default();
        let c = copy(Went::Off, Some(41));
        let ended = Copy { id: "pool/backups/nas-old".into(), task: None, ..copy(Went::Good, None) };
        let set = |id: &'static str, nightly| Set { nas: "nas.lan", id, nightly, taken: None, locked: false };
        let sets = [set("tank/photos", true), set("tank/games", true), set("tank/tmp", false)];
        let l = with(&b, &[], &[("nas-2.lan", "nas-2", &c), ("nas-2.lan", "nas-2", &ended)], &sets, &[], &[], |p| datasets(p, vec![], vec![], &mut View::default()));
        let t = l.iter().find_map(|l| l.table.as_ref()).unwrap();
        assert_eq!(t.rows.iter().map(|r| (r.cells[0].text.as_str(), r.cells[4].text.as_str(), r.picks)).collect::<Vec<_>>(), [("games", "Snapshots only", true), ("nas-old", "Ended", false), ("photos", "Paused at 41%", true), ("tmp", "Off", true)]);
        assert_eq!(acts(find(&l, "copy nas-2.lan/pool/backups/nas-photos")), ["Resume"]);
        let chips = &l[0].chips;
        assert_eq!(chips.iter().map(|c| (c.title.as_str(), c.count)).collect::<Vec<_>>(), [("All", 4), ("Paused", 1), ("No Backup", 2), ("Ended", 1)]);
    }

    #[test]
    fn a_failure_is_told_and_a_stop_is_none() {
        let hosts = super::super::machines::demo();
        let b = demo("basement", Local::now().timestamp());
        let vms = &hosts[1].reading.machines;
        let list = |p: &Page| machines(p, vec![], &mut View::default());
        let l = with(&b, vms, &[], &[], &[], &[], list);
        assert_eq!((find(&l, "vm attic/102").cells[4].text.as_str(), acts(find(&l, "vm attic/102"))), ("Failed", vec!["Try Again"]));
        assert_eq!(with(&b, vms, &[], &[], &[], &[], |p| watch(p).iter().filter(|i| i.state == Is::Bad).count()), 1);
        let stopped = ["x".to_string()];
        let l = with(&b, vms, &[], &[], &[], &stopped, list);
        assert_eq!(find(&l, "vm attic/102").cells[4].text, "Stopped");
        // a storage that is away is no proof that there is no backup
        let away = Board { away: vec!["pbs".into()], plans: b.plans.clone(), ..Default::default() };
        let l = with(&away, vms, &[], &[], &[], &[], list);
        assert_eq!((find(&l, "host attic").cells[4].text.as_str(), find(&l, "vm attic/101").cells[4].text.as_str()), ("Storage is away", "Not known"));
        assert_eq!(b.store_for(101).as_deref(), Some("backup-server"));
        assert_eq!(away.store_for(101), None);
    }
}
