//! The page Storage: the datasets of all TrueNAS servers, their pools and disks, and the users. And
//! the tabs of one dataset.

use super::accounts::{self, Account, All};
use super::copies::{Copy, Place, Went};
use super::health::{drive_size, since, took, Alert, Level, Made, Scrub, Version};
use super::machines::size;
use super::nas::Reading;
use super::pages::{count, of, open_end};
use super::sheet::{day, ic, section, upper, when, Line, BAD, GOOD, IDLE, LOOK};
use super::table::{bar, btn, buttons, cell, col, dim, plain, row, state, switch, Btn, Cell, List, Row, View};
use super::watch::{Item, Space};
use super::copies::no_room;
use std::collections::BTreeMap;

fn short(address: &str) -> &str {
    address.split('.').next().unwrap_or(address)
}

fn none() -> Cell {
    Cell::default()
}

/// "tank: 4.2 of 7.3 TB", for all pools of a TrueNAS in one bar.
fn space_cell(all: &[Space], limit: u32) -> Cell {
    let (used, total) = all.iter().fold((0, 0), |(u, t), s| (u + s.used, t + s.total));
    if total == 0 {
        return none();
    }
    let text = match all {
        [one] => format!("{}: {}", one.name, of(one.used, one.total)),
        _ => format!("{}: {}", count(all.len(), "pool", "pools"), of(used, total)),
    };
    bar(text, (used as f64 / total as f64) as f32, all.iter().any(|s| s.percent() >= limit))
}

// ---------------------------------------------------------------- datasets

/// A TrueNAS, as it is known now.
pub struct Nas<'a> {
    pub address: &'a str,
    /// None: it was not read yet, or never answered.
    pub reading: Option<&'a Reading>,
    pub problem: &'a str,
    pub busy: bool,
}

/// A dataset in the list.
#[derive(Debug, Clone, Default)]
pub struct One {
    pub nas: String,
    pub id: String,
    pub name: String,
    pub used: u64,
    /// Who can open it by SMB, and which servers by NFS, or "".
    pub people: String,
    pub servers: String,
    pub backup: (i32, String),
    pub protected: bool,
    /// What is wrong with it, or "".
    pub problem: String,
    pub locked: bool,
    /// Its permissions are being reset.
    pub working: bool,
}

pub const DATASETS: &str = "datasets";

/// What the column Backup says of a dataset.
pub fn backup_state(c: Option<&Copy>, nightly: bool) -> (i32, String) {
    let Some(t) = c.and_then(|c| c.task.as_ref()) else {
        return if nightly { (IDLE, "Snapshots only".into()) } else { (IDLE, "Off".into()) };
    };
    match t.went {
        Went::Good => (GOOD, "Up to date".into()),
        Went::Running => (LOOK, t.moved.percent.map_or("Running".into(), |p| format!("Running {p}%"))),
        Went::Bad => (BAD, "Failed".into()),
        Went::Waiting => (IDLE, "Waiting".into()),
        Went::Stopped => (IDLE, t.moved.percent.map_or("Stopped".into(), |p| format!("Stopped at {p}%"))),
        Went::Off => (LOOK, "Paused".into()),
    }
}

pub fn datasets(nas: &[Nas], all: &[One], limit: u32, bulk: Vec<Btn>, v: &mut View) -> Vec<Line> {
    let heads = nas.iter().map(|n| {
        let name = cell(short(n.address)).icon(ic::STORAGE).bold();
        let (used, mid, backup) = match n.reading {
            _ if !n.problem.is_empty() => (none(), none(), state(BAD, "Not connected")),
            None => (none(), none(), state(LOOK, "Connecting…")),
            Some(r) => (none(), space_cell(&r.space, limit), none()),
        };
        row(format!("nas {}", n.address), short(n.address), vec![name, used, mid, none(), backup]).opens()
    });
    let rows = all.iter().map(|d| {
        let shared = |t: &str| if t.is_empty() { dim("Not shared") } else { dim(t) };
        let mut state = state(d.backup.0, &d.backup.1);
        if d.working {
            state = super::table::state(LOOK, "Resetting…");
        }
        let people = if d.locked { dim("Locked") } else if d.problem.is_empty() { shared(&d.people) } else { dim(&d.problem).bad(true) };
        row(format!("dataset {}/{}", d.nas, d.id), format!("{} on {}", d.name, short(&d.nas)), vec![cell(&d.name).icon(ic::SHARE), dim(size(d.used)).by(d.used as f64), people, if d.locked { none() } else { shared(&d.servers) }, state])
            .opens()
            .picks(!d.locked && !d.working)
            .below(format!("nas {}", d.nas))
            .chip("Problems", !d.problem.is_empty() || d.backup.0 == BAD)
            .chip("Not Shared", d.people.is_empty() && d.servers.is_empty() && !d.locked)
            .chip("No Backup", !d.protected)
    });
    List {
        key: DATASETS,
        cols: vec![col("Dataset", 0), col("Used", 66).right(), col("People (SMB)", 170), col("Servers (NFS)", 170).wide(), col("Backup", 124)],
        chips: vec![("Problems", Some(BAD)), ("Not Shared", None), ("No Backup", None)],
        group: "TrueNAS",
        heads: heads.collect(),
        rows: rows.collect(),
        bulk,
        ..Default::default()
    }
    .lines(v)
}

// ---------------------------------------------------------------- pools and disks

pub struct Machine<'a> {
    pub nas: Nas<'a>,
    pub temps: &'a BTreeMap<String, i64>,
    /// "Open SSH", "Set Up SSH" or "".
    pub ssh: &'a str,
    /// Lines whose button was pressed.
    pub busy: Vec<String>,
    /// The warnings about it that the user dismissed, and when.
    pub quiet: Vec<(Item, i64)>,
}

fn alert(nas: &str, a: &Alert, busy: bool) -> Row {
    let dot = match a.level {
        Level::Note => IDLE,
        Level::Look => LOOK,
        Level::Bad => BAD,
    };
    let mut what = cell(open_end(&a.text));
    what.dot = Some(dot);
    row(format!("alert {nas} {}", a.id), &a.text, vec![what, dim(if a.at > 0 { upper(&when(a.at / 1000)) } else { String::new() }), buttons([btn("Dismiss").off(busy)])])
}

fn scrub(s: &Scrub) -> String {
    if s.stopped {
        return format!("Stopped {}", when(s.end.max(s.start) / 1000));
    }
    let errors = if s.errors == 0 { String::new() } else { format!(", {}", count(s.errors as usize, "error", "errors")) };
    format!("{}{}{errors}", upper(&day(s.end / 1000)), took((s.end - s.start) / 1000))
}

fn pool_state(status: &str) -> (i32, String) {
    match status {
        "" | "ONLINE" => (GOOD, "Online".into()),
        s => (BAD, upper(&s.to_lowercase())),
    }
}

fn pool(nas: &str, s: &Space, p: Option<&super::health::Pool>, limit: u32, busy: &[String]) -> Row {
    let key = format!("scrub {nas} {}", s.name);
    let used = bar(of(s.used, s.total), if s.total == 0 { 0.0 } else { (s.used as f64 / s.total as f64) as f32 }, s.percent() >= limit);
    let name = cell(&s.name).icon(ic::STORAGE).bold();
    let Some(p) = p else { return row(key, &s.name, vec![name, none(), used, none(), none(), none()]) };
    let (dot, word) = pool_state(&p.status);
    let now = p.scrub.as_ref().filter(|s| s.running);
    let last = match (&p.scrub, now) {
        (_, Some(s)) => bar(format!("{} {}%", if s.resilver { "Resilver" } else { "Scrub" }, s.percent), s.percent as f32 / 100.0, false),
        // (a resilver comes in the place of the last scrub, and nothing tells when that was)
        (Some(s), _) if s.resilver => dim(format!("Resilver {}", day(s.end / 1000))),
        (Some(s), _) => dim(scrub(s)).bad(s.errors > 0),
        (None, _) => dim("Never"),
    };
    let act = if now.is_some() { none() } else { buttons([btn("Scrub Now").off(busy.contains(&key))]) };
    let older = if p.older > 0 { dim(size(p.older)) } else { dim("None") };
    row(key, &s.name, vec![name, state(dot, word), used, older, last, act])
}

pub fn pools(all: &[Machine], limit: u32) -> Vec<Line> {
    let mut l = vec![];
    for m in all {
        let (a, n) = (m.nas.address, short(m.nas.address));
        if !l.is_empty() {
            l.push(Line::gap(&format!("gap {a}")));
        }
        let Some(r) = m.nas.reading else {
            l.push(Line { bad: !m.nas.problem.is_empty(), ..Line::heading(&format!("nas {a}"), n, if m.nas.problem.is_empty() { "Connecting…" } else { m.nas.problem }) });
            continue;
        };
        let h = &r.health;
        let up = if h.up > 0 { format!(", on for {}", since(h.up)) } else { String::new() };
        let about = if m.nas.problem.is_empty() { format!("TrueNAS {}{up}", r.version) } else { m.nas.problem.into() };
        let mut head = Line { bad: !m.nas.problem.is_empty(), ..Line::heading(&format!("nas {a}"), n, about) };
        head.buttons = std::iter::once(btn("Open Web Page")).chain((!m.ssh.is_empty()).then(|| btn(m.ssh))).collect();
        l.push(head);
        let mut alerts: Vec<Row> = h.alerts.iter().map(|o| alert(a, o, m.busy.contains(&format!("alert {a} {}", o.id)))).collect();
        alerts.extend(m.quiet.iter().map(|(i, at)| row(format!("item {}", i.key), &i.title, vec![dim(format!("{}. {}", i.title, open_end(&i.text))), dim(format!("Dismissed {}", day(*at))), buttons([btn("Show Again")])])));
        let mut above = false;
        if !alerts.is_empty() {
            let mut t = plain(&format!("alerts {a}"), vec![col("Alert", 0), col("", 140), col("", 100).right()], alerts);
            t.table.as_mut().unwrap().wraps = true;
            l.push(t);
            above = true;
        }
        if !r.space.is_empty() {
            if above {
                l.push(Line::gap(&format!("before pools {a}")));
            }
            let cols = vec![col("Pool", 0), col("State", 90), col("Used", 150), col("In Snapshots", 84).wide(), col("Last Scrub", 200), col("", 88).right()];
            l.push(plain(&format!("pools {a}"), cols, r.space.iter().map(|s| pool(a, s, h.pools.iter().find(|p| p.name == s.name), limit, &m.busy)).collect()));
        }
        if !h.drives.is_empty() {
            l.push(Line::gap(&format!("before disks {a}")));
            let cols = vec![col("Disk", 0), col("Pool", 70), col("Size", 50), col("Temp.", 46), col("Model", 130).wide(), col("Serial Number", 110), col("Read / Write / Checksum", 140).wide(), col("State", 92)];
            let rows = h.drives.iter().map(|d| {
                let (dot, word) = d.state();
                let refill = h.pools.iter().any(|p| p.name == d.pool && p.scrub.as_ref().is_some_and(|s| s.running && s.resilver)) && dot != GOOD && d.errors == 0;
                let errors = if d.pool.is_empty() { none() } else { dim(d.counts.map(|c| c.to_string()).join(" / ")).bad(d.errors > 0) };
                let temp = m.temps.get(&d.name).map_or(none(), |t| dim(format!("{t} °C")));
                row(format!("disk {a} {}", d.name), &d.name, vec![cell(&d.name).icon(ic::STORAGE), dim(&d.pool), dim(if d.size > 0 { drive_size(d.size) } else { String::new() }), temp, dim(&d.model), dim(&d.serial), errors, if refill { state(LOOK, "Resilver") } else { state(dot, word) }])
            });
            l.push(plain(&format!("disks {a}"), cols, rows.collect()));
        }
    }
    l
}

// ---------------------------------------------------------------- users and groups

pub fn people(all: &All, reading: bool, busy: bool) -> Vec<Line> {
    let mut l = vec![];
    for (title, list, person) in [("Users", accounts::people(all), true), ("Groups", accounts::groups(all), false)] {
        section(&mut l, title, if reading { "Asking the TrueNAS servers…" } else { "" });
        let head = l.last_mut().unwrap();
        head.action = if person { "Add User" } else { "Add Group" }.into();
        head.text = head.action.clone();
        head.off = busy;
        let rows: Vec<Row> = list.iter().map(|a| account(all, a, person, busy)).collect();
        if rows.is_empty() {
            l.push(Line::hint(&format!("no {title}"), if reading { "" } else if person { "No users yet." } else { "No groups yet." }));
            continue;
        }
        l.push(plain(&format!("table {title}"), vec![col("Name", 0), col(if person { "Groups" } else { "Users" }, 150), col("Can Open", 270), col("On All TrueNAS", 110), col("", 74).right()], rows));
    }
    l
}

fn account(all: &All, a: &Account, person: bool, busy: bool) -> Row {
    let what = if person { "user" } else { "group" };
    let differs = a.differs();
    let missing = !a.missing.is_empty();
    let (state, act) = match &differs {
        None if missing => (state(LOOK, format!("Not on {}", a.missing.len())), buttons([btn("Repair").off(busy)])),
        None => (state(GOOD, "Yes"), none()),
        Some(_) => (state(BAD, "Differs"), buttons([btn("Repair").off(busy)])),
    };
    let with = if a.with.is_empty() { String::new() } else { a.with.join(", ") };
    let open = accounts::can_open(all, a, person);
    row(format!("{what} {}", a.name), &a.name, vec![cell(&a.name).icon(if person { ic::PERSON } else { ic::PEOPLE }), dim(with), dim(open_list(&open)), state, act]).opens()
}

/// "Can change audio, and read archive" as a list, for its column.
fn open_list(t: &str) -> String {
    match t.strip_prefix("Can ") {
        Some(r) => match r.split_once(", and read ") {
            Some((change, read)) => format!("{}, {read} (read only)", change.trim_start_matches("change ")),
            None => r.strip_prefix("change ").map(String::from).or_else(|| r.strip_prefix("read ").map(|r| format!("{r} (read only)"))).unwrap_or(r.into()),
        },
        None => "Nothing".into(),
    }
    .replace(" and ", ", ")
}

// ---------------------------------------------------------------- one dataset: snapshots and backup

/// What is kept of a dataset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keep {
    #[default]
    Off,
    Snapshots,
    Backup,
}

pub const KEEPS: [&str; 3] = ["Off", "Nightly Snapshots", "Nightly Snapshots and Backup"];

impl Keep {
    pub fn of(i: usize) -> Keep {
        [Keep::Off, Keep::Snapshots, Keep::Backup][i.min(2)]
    }
}

/// "nas-backup, pool store, 5.2 TB free"
pub fn place_text(p: &Place) -> String {
    match &p.into {
        Some((id, has)) => format!("{}, {id}, goes on with {}", short(&p.nas), size(*has)),
        None => format!("{}, pool {}, {} free", short(&p.nas), p.pool, size(p.free)),
    }
}

pub struct Kept<'a> {
    pub nas: &'a str,
    pub used: u64,
    pub older: u64,
    /// As it is, and as it was picked on the page.
    pub now: Keep,
    pub wish: Keep,
    pub places: &'a [Place],
    pub place: usize,
    /// The TrueNAS with its copy, and the copy.
    pub copy: Option<(&'a str, &'a Copy)>,
    /// The snapshot task, as it is set for all: the hour and the days.
    pub hour: u32,
    pub days: u32,
    /// What only this one has: another hour or number of days.
    pub own: Option<String>,
    /// None while they are read.
    pub versions: Option<&'a [Version]>,
    /// Those of its copy, by their names after the @.
    pub there: &'a [String],
    pub can_open: bool,
    pub busy: bool,
    /// The host that the picked TrueNAS and this one both run on.
    pub together: Option<String>,
    /// The copy is stopped or started now, in words.
    pub working: Option<&'a str>,
    /// How many days those stay that Crawlspace took before a change.
    pub before: u32,
    /// The end of the backup is asked about: what is picked there.
    pub ending: Option<End>,
}

/// What stays when a backup ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct End {
    pub snapshots: bool,
    pub copy: bool,
}

impl Default for End {
    fn default() -> End {
        End { snapshots: true, copy: true }
    }
}

pub fn schedule(hour: u32, days: u32) -> String {
    format!("Every night at {hour:02}:00, kept for {days} days")
}

/// The rows of the last backup: a state, what can be done now.
fn last_backup(k: &Kept, c: &Copy) -> Option<Row> {
    let t = c.task.as_ref()?;
    let at = t.at.map(|a| upper(&when(a / 1000)));
    let (what, acts) = match t.went {
        _ if k.working.is_some() => (state(LOOK, k.working.unwrap_or_default()), vec![]),
        Went::Running => {
            let text = if t.moved.total > 0 { t.moved.text() } else { "Running".into() };
            (match t.moved.percent { Some(p) => bar(text, p as f32 / 100.0, false), None => state(LOOK, text) }, vec![btn("Stop").ask("Stop this backup? What was sent is kept, and the next one goes on from there.", "Stop"), btn("Pause"), btn("End").off(true)])
        }
        Went::Off => (state(LOOK, at.map_or("Paused".into(), |a| format!("Paused. The last one was {}", lower(&a)))), vec![btn("Resume").first(), btn("End")]),
        Went::Bad => (state(BAD, format!("Failed {}: {}", at.as_deref().map(lower).unwrap_or_default(), open_end(t.why.lines().next().unwrap_or_default()))), vec![btn("Try Again"), btn("Pause"), btn("End")]),
        Went::Stopped => (state(IDLE, "Stopped. It goes on with the next one"), vec![btn("Resume").first(), btn("Pause"), btn("End")]),
        Went::Waiting => (state(IDLE, "The first one is still to come"), vec![btn("Back Up Now"), btn("Pause"), btn("End")]),
        Went::Good => (state(GOOD, at.unwrap_or_else(|| "Up to date".into())), vec![btn("Back Up Now"), btn("Pause"), btn("End")]),
    };
    Some(row("backup", "Last Backup", vec![cell("Last Backup"), what, buttons(acts)]))
}

fn lower(t: &str) -> String {
    let mut c = t.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

pub fn kept(k: &Kept) -> Vec<Line> {
    let mut l = vec![];
    let off = k.busy || k.working.is_some();
    if let (Some(e), Some((on, c))) = (k.ending, k.copy) {
        l.push(Line::heading("end", "End the backup?", ""));
        l.push(Line::choice("end snapshots", ic::CAMERA, format!("Nightly Snapshots on {}", short(k.nas)), if e.snapshots { "The dataset still gets a snapshot every night" } else { "One snapshot stays, so that the backup can resume" }, vec!["Keep the Schedule".into(), "Stop Them Too".into()], !e.snapshots as usize));
        l.push(Line::choice("end copy", ic::SHIELD, format!("The Copy on {}", short(on)), if e.copy { "It stays under Backups as Ended, and can resume or become a normal dataset".into() } else { format!("Frees {} on {}. It can’t be brought back", size(c.used), short(on)) }, vec!["Keep It".into(), "Delete It".into()], !e.copy as usize));
        l.push(Line::row("end", "", "", "").act("End Backup").first().other("Cancel"));
        return l;
    }
    l.push(Line::choice("keep", ic::SHIELD, "Protection", match k.wish { Keep::Off => "Nothing brings deleted files back", Keep::Snapshots => "Brings back deleted and changed files, but doesn’t help when the pool is lost", Keep::Backup => "" }, KEEPS.iter().map(|t| t.to_string()).collect(), k.wish as usize).off(off));
    if k.wish == Keep::Backup && k.now != Keep::Backup {
        let none = k.places.is_empty();
        let room = k.places.get(k.place).filter(|p| p.into.is_none()).and_then(|p| no_room(k.used, p.free));
        l.push(Line::choice("place", ic::STORAGE, "Back Up To", if none { "Connect a second TrueNAS for this".into() } else { room.clone().or(k.together.as_ref().map(|h| format!("Both run on {h}, so it does not help when that host is lost"))).unwrap_or_default() }, if none { vec!["No Other TrueNAS".into()] } else { k.places.iter().map(place_text).collect() }, k.place).off(off || none));
        l.push(Line::row("start", ic::SYNC, "Start the Backup", "").act("Start").first().other("Cancel").off(off || none || room.is_some()));
        if room.is_some() {
            l.iter_mut().filter(|l| l.key == "place").for_each(|l| l.bad = true);
        }
    }
    let facts = vec![col("", 200), col("", 0), col("", 250).right()];
    let mut rows = vec![];
    if let Some((on, c)) = k.copy.filter(|_| k.now == Keep::Backup) {
        rows.push(row("there", "Backup", vec![cell("Back Up To"), dim(format!("{} on {}, {}", c.id, short(on), size(c.used))), none()]));
        rows.extend(last_backup(k, c));
    }
    if k.wish != Keep::Off {
        rows.insert(rows.len().min(1), row("schedule", "Schedule", vec![cell("Schedule"), dim(k.own.clone().unwrap_or_else(|| schedule(k.hour, k.days))), buttons([btn("Change for All")])]));
    }
    if !rows.is_empty() {
        l.push(Line::gap("before facts"));
        l.push(plain("facts", facts, rows));
    }
    section(&mut l, "Snapshots", &match k.versions {
        None => "Reading…".to_string(),
        Some(v) if v.is_empty() => "None".into(),
        Some(v) => format!("{} in {}", size(k.older), count(v.len(), "snapshot", "snapshots")),
    });
    let head = l.last_mut().unwrap();
    (head.action, head.text, head.off) = ("Take Snapshot".into(), "Take Snapshot".into(), k.busy);
    if let Some(v) = k.versions.filter(|v| !v.is_empty()) {
        l.push(snapshots(k, v));
        if !k.can_open {
            l.push(Line::hint("smb", "Turn SMB on under Access to open snapshots in File Explorer."));
        }
    }
    l
}

fn snapshots(k: &Kept, all: &[Version]) -> Line {
    let mut all: Vec<&Version> = all.iter().collect();
    all.sort_by_key(|v| std::cmp::Reverse(v.at));
    let on = k.copy.map(|(on, _)| short(on));
    let rows = all.into_iter().map(|v| {
        let made = v.made();
        let title = match made {
            m if m.comes_and_goes() => upper(&when(v.at)),
            _ if v.name().starts_with("manual-") => upper(&when(v.at)),
            _ => format!("{}, {}", upper(&when(v.at)), if made == Made::Before { lower(&v.title()) } else { v.title() }),
        };
        let goes = match v.goes(k.before) {
            Some(at) => format!("Until {}", day(at)),
            None if made.comes_and_goes() => format!("{} days", k.days),
            None => "Until deleted".into(),
        };
        let there = match on {
            Some(_) if k.there.iter().any(|n| n == v.name()) => cell("").icon(ic::CHECK),
            _ => none(),
        };
        let ask = if made == Made::Nightly { "Delete this snapshot? If it is the last one that the backup has too, the next backup copies everything again." } else { "Delete this snapshot? What is only in it is gone for good." };
        let mut acts = vec![];
        if k.can_open {
            acts.push(btn("Open"));
        }
        if !v.held {
            acts.push(btn("Delete").ask(ask, "Delete").off(k.busy));
        }
        row(format!("version {}", v.id), &title, vec![cell(&title).icon(ic::CAMERA).by(v.at as f64), dim(if v.used < 1 << 20 { "Under 1 MB".into() } else { size(v.used) }), dim(goes), there, buttons(acts)])
    });
    let mut cols = vec![col("Snapshot", 0), col("Holds", 84).right(), col("Kept", 130).wide(), col(if on.is_some() { "In Backup" } else { "" }, 76), col("", 136).right()];
    if on.is_none() {
        cols[3].width = 1;
    }
    plain("snapshots", cols, rows.collect())
}

// ---------------------------------------------------------------- an ended backup

pub struct Ended<'a> {
    pub on: &'a str,
    pub copy: &'a Copy,
    /// The first TrueNAS and its dataset, if both are still there.
    pub from: Option<(&'a str, &'a str)>,
    /// What it would be called as a normal dataset.
    pub name: &'a str,
    /// Why that name can't be taken, or "".
    pub problem: &'a str,
    pub can_open: bool,
    pub busy: bool,
}

/// What can be done with a copy that is not renewed any more.
pub fn ended(e: &Ended) -> Vec<Line> {
    let c = e.copy;
    let on = short(e.on);
    let mut l = vec![];
    l.push(match e.from {
        Some((nas, id)) => Line::row("resume", ic::SYNC, "Resume the Backup", if c.empty { format!("Goes on where the first copy of {id} on {} ended", short(nas)) } else { format!("Sends what is new in {id} on {}", short(nas)) }).act("Resume").first(),
        None => Line::row("resume", ic::SYNC, "Resume the Backup", "The dataset that it was made from is gone").act("Resume").off(true),
    });
    if c.empty {
        l.push(Line::row("use", ic::SHARE, "Use as Normal Dataset", "Not possible, as the first copy is not complete").act("Use").off(true));
    } else {
        l.push(Line::typed("name", ic::TAG, "Use as Normal Dataset", if e.problem.is_empty() { format!("Its name in {}. Nothing is copied", c.id.split('/').next().unwrap_or_default()) } else { e.problem.into() }, e.name).bad(!e.problem.is_empty()));
        l.push(Line::row("use", ic::SHARE, "", "It can be shared and changed then").act("Use").off(!e.problem.is_empty() || e.name.trim().is_empty()));
        l.push(Line::row("files", ic::FILE, "Get Files Back", if e.can_open { "Opens the copy in File Explorer, read only" } else { "Use it as a normal dataset first, then share it" }).act("Open").off(!e.can_open));
    }
    l.iter_mut().for_each(|r| r.off |= e.busy);
    l.push(Line::gap("before delete"));
    l.push(Line::confirm("delete copy", "Delete the Copy", format!("Frees {} on {on}. It can’t be brought back", size(c.used)), if e.busy { "" } else { c.name() }));
    l
}

/// What the switches of the tables of Access say. Its rows are made by the app, which knows who
/// can have a level; this only draws them.
pub struct Access {
    pub key: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub on: bool,
    pub rows: Vec<Who>,
    pub off: bool,
}

pub struct Who {
    pub key: String,
    pub name: String,
    pub about: String,
    pub icon: &'static str,
    /// 1 may read, 2 may also change.
    pub level: usize,
    /// It comes by something else, so it has no choice here.
    pub fixed: String,
}

pub fn access(a: &Access) -> Line {
    let head = Row { head: true, ..row(a.key, a.title, vec![cell(a.title).icon(a.icon).bold(), switch(a.on), buttons(a.on.then(|| btn("Add").off(a.off)))]) };
    let rows = a.rows.iter().filter(|_| a.on).map(|w| {
        let name = if w.about.is_empty() { w.name.clone() } else { format!("{}, {}", w.name, w.about) };
        let level = if w.fixed.is_empty() { super::table::choice(vec!["Read Only".into(), "Read and Change".into()], w.level.saturating_sub(1).min(1)) } else { dim(&w.fixed) };
        row(&w.key, &w.name, vec![cell(name).icon(w.icon), level, if w.fixed.is_empty() { buttons([btn("Remove").off(a.off)]) } else { none() }])
    });
    plain(&format!("access {}", a.key), vec![col("", 0), col("", 180), col("", 90).right()], std::iter::once(head).chain(rows).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::copies::{Moved, Task};
    use crate::core::sheet::Show;

    fn copy(went: Went) -> Copy {
        Copy { id: "store/backups/nas-main-audio".into(), used: 84 << 30, task: Some(Task { id: 1, source: "tank/audio".into(), host: "nas-main.lan".into(), days: 30, hour: 2, went, at: Some(1_760_000_000_000), moved: Moved { percent: Some(41), ..Default::default() }, ..Default::default() }), ..Default::default() }
    }

    fn kept_of<'a>(c: Option<(&'a str, &'a Copy)>, ending: Option<End>) -> Kept<'a> {
        let now = if c.is_some() { Keep::Backup } else { Keep::Off };
        Kept { nas: "nas-main.lan", used: 1 << 30, older: 0, now, wish: now, places: &[], place: 0, copy: c, hour: 2, days: 30, own: None, versions: Some(&[]), there: &[], can_open: true, busy: false, together: None, working: None, before: 30, ending }
    }

    fn words(l: &[Line], key: &str) -> Vec<String> {
        l.iter().filter_map(|l| l.table.as_ref()).flat_map(|t| &t.rows).filter(|r| r.key == key).flat_map(|r| &r.cells).flat_map(|c| &c.buttons).map(|b| b.text.clone()).collect()
    }

    #[test]
    fn a_backup_offers_what_fits_its_state() {
        for (went, all) in [(Went::Good, vec!["Back Up Now", "Pause", "End"]), (Went::Running, vec!["Stop", "Pause", "End"]), (Went::Off, vec!["Resume", "End"]), (Went::Bad, vec!["Try Again", "Pause", "End"])] {
            let c = copy(went);
            assert_eq!(words(&kept(&kept_of(Some(("nas-backup.lan", &c)), None)), "backup"), all);
        }
        assert_eq!(backup_state(Some(&copy(Went::Running)), true), (LOOK, "Running 41%".into()));
        assert_eq!(backup_state(None, true).1, "Snapshots only");
        assert_eq!(backup_state(None, false).1, "Off");
    }

    #[test]
    fn the_end_asks_for_both_and_shows_nothing_else() {
        let c = copy(Went::Good);
        let l = kept(&kept_of(Some(("nas-backup.lan", &c)), Some(End::default())));
        assert_eq!(l.iter().filter(|l| l.show == Show::Choice).map(|l| l.choice).collect::<Vec<_>>(), [0, 0]);
        assert_eq!(l.last().unwrap().action, "End Backup");
        assert!(l.iter().all(|l| l.table.is_none()));
    }

    #[test]
    fn an_unfinished_copy_can_only_resume_or_go() {
        let c = Copy { empty: true, task: None, ..copy(Went::Good) };
        let e = |from| ended(&Ended { on: "nas-backup.lan", copy: &c, from, name: "audio", problem: "", can_open: true, busy: false });
        let l = e(Some(("nas-main.lan", "tank/audio")));
        assert_eq!(l.iter().filter(|l| !l.action.is_empty() && !l.off).map(|l| l.action.as_str()).collect::<Vec<_>>(), ["Resume"]);
        assert!(e(None)[0].off);
        assert_eq!(l.last().unwrap().text, "nas-main-audio");
    }

    #[test]
    fn what_a_user_can_open_is_a_list() {
        assert_eq!(open_list("Can change audio and videos, and read archive"), "audio, videos, archive (read only)");
        assert_eq!(open_list("Can read archive"), "archive (read only)");
        assert_eq!(open_list("Can\u{2019}t open anything yet"), "Nothing");
    }

    #[test]
    fn the_disks_say_what_the_truenas_says() {
        let r = crate::core::nas::demo();
        let none = BTreeMap::new();
        let m = Machine { nas: Nas { address: "nas-main.lan", reading: Some(&r), problem: "", busy: false }, temps: &none, ssh: "Open SSH", busy: vec![], quiet: vec![] };
        let l = pools(&[m], 80);
        let disks = l.iter().find(|l| l.key == "disks nas-main.lan").and_then(|l| l.table.as_ref()).unwrap();
        assert_eq!(disks.rows[3].cells[6].text, "0 / 0 / 3");
        assert!(disks.rows[3].cells[6].bad);
        assert_eq!(words(&l, "scrub nas-main.lan tank"), ["Scrub Now"]);
    }
}
