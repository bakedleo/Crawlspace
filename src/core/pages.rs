//! What the newer pages say: the overview, one TrueNAS, older versions, the hardware of a machine,
//! its snapshots and backups, one app, and the weekly updates.

use super::apps::{App, Details, Kind as AppKind, Power, State as AppState};
use super::hardware::{amounts, snapshot_name, Backup, Certificates, Hardware, Snapshot, Wish, MEMORY, NIGHTS, SIZES};
use super::health::{holds, keep_text, since, Level, Made, Version, KEEP, STAYS};
use super::history::{About, History};
use super::machines::{size, Host, Machine, Node};
use super::nas::Reading;
use super::sheet::{day, ic, section, upper, when, Line, Meter, Sheet, BAD, GOOD, IDLE, LOOK};
use super::watch::{Item, Place, Space, State, Warn};
use super::weekly::{Weekly, DAYS};
use crate::net::hardware::{Look, Store};
use std::collections::BTreeMap;

/// "41 of 64 GB", or "310 GB of 1.8 TB" when the units differ.
pub fn of(used: u64, total: u64) -> String {
    let (u, t) = (size(used), size(total));
    match (u.split_once(' '), t.split_once(' ')) {
        (Some((n, a)), Some((_, b))) if a == b => format!("{n} of {t}"),
        _ => format!("{u} of {t}"),
    }
}

fn meter(name: impl Into<String>, used: u64, total: u64, limit: u32) -> Meter {
    let s = Space { name: String::new(), used, total };
    Meter { name: name.into(), text: of(used, total), part: if total == 0 { 0.0 } else { (used as f64 / total as f64) as f32 }, bad: s.percent() >= limit }
}

fn processor(part: f64, of: Option<u32>) -> Meter {
    let p = (part * 100.0).round().clamp(0.0, 100.0);
    Meter { name: "Processor".into(), text: of.map_or(format!("{p}%"), |n| format!("{p}% of {n}")), part: part as f32, bad: false }
}

// ---------------------------------------------------------------- overview

/// How it is, for the title: how many problems, and how much else there is to look at.
pub fn looks(bad: usize, look: usize) -> String {
    let bad = (bad > 0).then(|| count(bad, "problem", "problems"));
    let look = (look > 0).then(|| format!("{look} to look at"));
    match (bad, look) {
        (None, None) => "All is well".into(),
        (Some(b), Some(l)) => format!("{b}, {l}"),
        (b, l) => b.or(l).unwrap_or_default(),
    }
}

pub struct Overview<'a> {
    /// The backups that run now (backups::runs).
    pub running: Vec<Line>,
    pub items: &'a [Item],
    /// Those that the user dismissed.
    pub dismissed: &'a [(Item, i64)],
    /// Keys of items whose button was pressed and that are being solved.
    pub busy: &'a [String],
    /// The machines with old certificates for Secure Boot: key and name.
    pub certificates: &'a [(String, String)],
    /// The same for Windows, which may ask for its recovery key afterwards.
    pub windows: &'a [(String, String)],
    /// The updates of the servers: title, line, and the button.
    pub updates: (String, String, bool),
    pub old_shares: (String, String),
    pub weekly: &'a Weekly,
    pub hosts: &'a [Host],
    /// The pools of each TrueNAS, by its short name.
    pub nas: &'a [(String, String, Vec<Space>, String)],
    pub history: &'a History,
    pub limit: u32,
}

fn icon_of(i: &Item) -> &'static str {
    match i.key.split(' ').next().unwrap_or_default() {
        "drive" | "pool" | "files" | "space" => ic::STORAGE,
        "share" => ic::SHARE,
        "copy" => ic::SHIELD,
        "app" => ic::APPS,
        "host" => ic::SERVER,
        _ => ic::WARNING,
    }
}

/// Without the full stop that a message of Windows has.
fn open_end(t: &str) -> String {
    t.trim().trim_end_matches('.').to_string()
}

pub fn overview(o: &Overview) -> Sheet {
    let mut l = vec![];
    let bad: Vec<&Item> = o.items.iter().filter(|i| i.state == State::Bad).collect();
    let look = !o.certificates.is_empty() as usize + o.windows.len();
    let n = bad.len() + look;
    if o.hosts.is_empty() && o.nas.is_empty() {
        l.push(Line::row("set up", ic::SERVER, "No Server Yet", "Add a Proxmox host or a TrueNAS, and this page shows how they are").act("Set Up Crawlspace").first());
        return Sheet { title: "Overview".into(), lines: l, ..Default::default() };
    }
    if !o.running.is_empty() {
        section(&mut l, "Running Now", "");
        l.extend(o.running.iter().cloned());
    }
    section(&mut l, "Needs a Look", "");
    for i in &bad {
        let mut r = Line::row(&format!("item {}", i.key), icon_of(i), &i.title, open_end(&i.text)).state(BAD, "Problem");
        r.opens = i.place != Place::Nowhere;
        r.action = i.action.into();
        r.other = "Dismiss".into();
        r.off = o.busy.contains(&i.key);
        l.push(r);
    }
    if !o.certificates.is_empty() {
        let names = o.certificates.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>();
        let one = names.len() == 1;
        l.push(
            Line::row("certificates", ic::SHIELD, if one { format!("{} Has Old Secure Boot Certificates", names[0]) } else { format!("{} Machines Have Old Secure Boot Certificates", names.len()) }, if one { "It has to be off for a moment to get the new ones".to_string() } else { format!("{}. Each has to be off for a moment", names.join(", ")) })
                .state(LOOK, "Needs a look")
                .act("Renew")
                .ask(if one { format!("Shut {} down, renew its certificates, and start it again?", names[0]) } else { "Shut them down one after another, renew the certificates, and start them again?".into() }, "Renew")
                .off(o.busy.iter().any(|b| b == "certificates")),
        );
    }
    for (key, name) in o.windows {
        l.push(Line::row(&format!("certificate {key}"), ic::SHIELD, format!("{name} Has Old Secure Boot Certificates"), "It is Windows. Its page says what to look at first").state(LOOK, "Needs a look").opens());
    }
    if n == 0 {
        let (title, text) = if o.dismissed.is_empty() { ("All Is Well", "Nothing that Crawlspace watches has a problem") } else { ("Nothing New", "All else that Crawlspace watches is well") };
        l.push(Line::row("well", ic::CHECK, title, text).state(GOOD, "Good"));
    }
    if !o.dismissed.is_empty() {
        let names = o.dismissed.iter().map(|(i, _)| i.title.as_str()).collect::<Vec<_>>().join(", ");
        l.push(Line::row("dismissed", ic::INFO, "Dismissed Warnings", names).state(IDLE, format!("{} dismissed", o.dismissed.len())).opens());
    }
    let mut todo = vec![];
    let (title, about, can) = &o.updates;
    if !title.is_empty() {
        let about = if *can && o.weekly.on { format!("{}{}They install by themselves on {}", about, if about.is_empty() { "" } else { ". " }, o.weekly.when()) } else { about.clone() };
        let r = Line::row("updates", ic::DOWNLOAD, title, about).opens();
        todo.push(if *can { r.act("Update All").first() } else { r });
    }
    if !o.old_shares.0.is_empty() {
        todo.push(Line::row("old shares", ic::SHARE, &o.old_shares.0, &o.old_shares.1).opens());
    }
    for h in o.hosts {
        for n in h.reading.nodes.iter().filter(|n| n.updates > 0) {
            todo.push(Line::row(&format!("node {}/{}", h.id, n.name), ic::SERVER, format!("{} for {}", count(n.updates as usize, "Update", "Updates"), n.name), "Of the Proxmox host itself").opens());
        }
    }
    if !todo.is_empty() {
        section(&mut l, "To Do", "");
        l.extend(todo);
    }
    section(&mut l, "Hosts and Storage", "");
    for h in o.hosts {
        for n in &h.reading.nodes {
            let name = if h.reading.nodes.len() > 1 { &n.name } else { &h.name };
            if !n.online {
                l.push(Line::row(&format!("host {}/{}", h.id, n.name), ic::SERVER, name, "It is off or does not answer").bad(true).opens());
                continue;
            }
            let (used, total) = n.stores.iter().fold((0, 0), |(u, t), s| (u + s.used, t + s.total));
            let mut m = vec![processor(n.cpu, None), meter("Memory", n.memory_used, n.memory, 95)];
            if total > 0 {
                m.push(Meter { bad: n.stores.iter().any(|s| s.percent() >= o.limit), ..meter("Storage", used, total, 101) });
            }
            l.push(Line::meters(&format!("host {}/{}", h.id, n.name), ic::SERVER, name, m).opens());
        }
    }
    for (address, short, pools, problem) in o.nas {
        if pools.is_empty() {
            l.push(Line::row(&format!("nas {address}"), ic::STORAGE, short, if problem.is_empty() { "It did not answer yet" } else { problem }).bad(!problem.is_empty()).opens());
        } else {
            l.push(Line::meters(&format!("nas {address}"), ic::STORAGE, short, pools.iter().map(|p| meter(&p.name, p.used, p.total, o.limit)).collect()).opens());
        }
    }
    section(&mut l, "What Crawlspace Did", "");
    if o.history.events.is_empty() {
        l.push(Line::row("nothing", ic::CLOCK, "Nothing Yet", "What it changes on your servers appears here"));
    } else {
        l.last_mut().unwrap().action = "Show All".into();
        l.extend(o.history.latest(3).enumerate().map(event));
    }
    Sheet { title: "Overview".into(), state: if !bad.is_empty() { BAD } else if n > 0 { LOOK } else { GOOD }, state_text: if n == 0 && !o.dismissed.is_empty() { "Nothing new".into() } else { looks(bad.len(), look) }, tools: vec!["Check Now".into()], lines: l, ..Default::default() }
}

fn dismissed_rows(l: &mut Vec<Line>, all: &[(Item, i64)], opens: bool) {
    for (i, at) in all {
        let mut r = Line::row(&format!("item {}", i.key), icon_of(i), &i.title, format!("{}. Dismissed {}", open_end(&i.text), when(*at))).state(IDLE, "Dismissed").act("Show Again");
        r.opens = opens && i.place != Place::Nowhere;
        l.push(r);
    }
}

const COMES_BACK: &str = "They come back with a notice when they get worse: more errors, another disk, or a pool that gets fuller";

/// The warnings that the user dismissed and that are still true.
pub fn dismissed(all: &[(Item, i64)]) -> Sheet {
    let mut l = vec![Line::hint("how", format!("{COMES_BACK}."))];
    if all.is_empty() {
        l = vec![Line::row("none", ic::CHECK, "None", "No warning is dismissed")];
    }
    dismissed_rows(&mut l, all, true);
    Sheet { title: "Dismissed Warnings".into(), lines: l, ..Default::default() }
}

fn count(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}

fn event((i, e): (usize, &super::history::Event)) -> Line {
    let icon = match e.about {
        About::Machine => ic::DESKTOP,
        About::Updates => ic::DOWNLOAD,
        About::Share => ic::SHARE,
        About::Access => ic::KEY,
        About::Backup => ic::SHIELD,
        About::App => ic::APPS,
        About::Disk => ic::STORAGE,
    };
    let sub = if e.text.is_empty() { upper(&when(e.at)) } else { format!("{}. {}", upper(&when(e.at)), open_end(&e.text)) };
    Line::row(&format!("event {} {i}", e.at), icon, &e.title, sub).state(if e.failed { BAD } else { GOOD }, if e.failed { "Failed" } else { "Done" })
}

pub fn history(h: &History) -> Sheet {
    let mut l: Vec<Line> = vec![];
    let mut last = String::new();
    for (i, e) in h.latest(usize::MAX).enumerate() {
        let d = upper(&day(e.at));
        if d != last {
            section(&mut l, &d, "");
            last = d;
        }
        l.push(event((i, e)));
    }
    Sheet { title: "What Crawlspace Did".into(), lines: l, ..Default::default() }
}

// ---------------------------------------------------------------- one TrueNAS

/// The title of the row with the button for it.
const SCRUB: &str = "Scrub";

pub fn nas(address: &str, r: &Reading, temps: &BTreeMap<String, i64>, limit: u32, can_ssh: bool, busy: &[String], dismissed: &[(Item, i64)]) -> Sheet {
    let h = &r.health;
    let short = address.split('.').next().unwrap_or(address);
    let problems = h.problems(short);
    let up = if h.up > 0 { format!(", on for {}", since(h.up)) } else { String::new() };
    let mut first = Line::row("nas", ic::SERVER, if r.version.is_empty() { "TrueNAS".into() } else { format!("TrueNAS {}", r.version) }, format!("{address}{up}")).act("Open Web Page");
    if can_ssh {
        first = first.other("Open SSH");
    }
    let mut l = vec![first];
    section(&mut l, "Alerts", "What this TrueNAS reports");
    if h.alerts.is_empty() {
        l.push(Line::row("no alerts", ic::CHECK, "No Alerts", "It has nothing to report"));
    }
    for a in &h.alerts {
        let (dot, word, icon) = match a.level {
            Level::Note => (IDLE, "Good to know", ic::INFO),
            Level::Look => (LOOK, "Needs a look", ic::WARNING),
            Level::Bad => (BAD, "Problem", ic::WARNING),
        };
        let key = format!("alert {}", a.id);
        let at = if a.at > 0 { upper(&when(a.at / 1000)) } else { String::new() };
        // (one line has no room for a long one)
        let text = open_end(&a.text);
        let (title, sub) = if text.chars().count() <= 50 { (text, at) } else { (if a.level == Level::Note { "News".into() } else { "Reported by the TrueNAS".to_string() }, [text, at].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ")) };
        l.push(Line::row(&key, icon, title, sub).state(dot, word).act("Dismiss").off(busy.contains(&key)));
    }
    if !dismissed.is_empty() {
        section(&mut l, "Dismissed Warnings", COMES_BACK);
        dismissed_rows(&mut l, dismissed, false);
    }
    section(&mut l, "Pools", "");
    for p in &r.space {
        let more = h.pools.iter().find(|o| o.name == p.name);
        let mut m = vec![meter("Used", p.used, p.total, limit)];
        if let Some(o) = more.map(|o| o.older).filter(|o| *o > 0) {
            m.push(Meter { name: "Used by snapshots".into(), text: size(o), part: if p.total == 0 { 0.0 } else { (o as f64 / p.total as f64) as f32 }, bad: false });
        }
        l.push(Line::meters(&format!("pool {}", p.name), ic::STORAGE, &p.name, m));
        let Some(pool) = more else { continue };
        scans(&mut l, pool, busy);
    }
    if !h.drives.is_empty() {
        section(&mut l, "Disks", "");
        for d in &h.drives {
            let (dot, word) = d.state();
            l.push(Line::row(&format!("drive {}", d.name), ic::STORAGE, &d.name, d.details(temps.get(&d.name).copied())).state(dot, word));
        }
    }
    let (state, word) = match problems.len() {
        0 => (GOOD, "Good".to_string()),
        _ => (BAD, "Problem".into()),
    };
    Sheet { title: short.into(), state, state_text: word, tools: vec!["Check Now".into()], lines: l, ..Default::default() }
}

/// The scrub of a pool and the button for it. A resilver has a row of its own, so that the button
/// never stands beside it.
fn scans(l: &mut Vec<Line>, pool: &super::health::Pool, busy: &[String]) {
    let (name, last) = (&pool.name, pool.scrub.as_ref());
    let rebuild = last.filter(|s| s.resilver);
    if let Some(s) = rebuild {
        let (text, dot, word) = s.about(|ms| when(ms / 1000));
        l.push(Line::row(&format!("rebuild {name}"), ic::SYNC, "Resilver", upper(&text)).state(dot, word).bad(dot == BAD));
    }
    let key = format!("scrub {name}");
    let what = format!("Reads all data in {name} and repairs errors");
    let row = match last.filter(|s| !s.resilver) {
        Some(s) => {
            let (text, dot, word) = s.about(|ms| when(ms / 1000));
            Line::row(&key, ic::SYNC, SCRUB, format!("{what}. {}", if s.running || s.stopped { text } else { format!("Last: {text}") })).state(dot, word).bad(dot == BAD)
        }
        // (the TrueNAS only tells of the newer one)
        None if rebuild.is_some() => Line::row(&key, ic::SYNC, SCRUB, what),
        None => Line::row(&key, ic::SYNC, SCRUB, what).state(IDLE, "Never"),
    };
    // (ZFS does one of the two at a time)
    match last.filter(|s| s.running) {
        Some(s) if !s.resilver => l.push(row),
        running => l.push(row.act("Start Scrub").off(running.is_some() || busy.contains(&key))),
    }
}

// ---------------------------------------------------------------- older versions

/// Whether one is kept each night.
pub struct Nights {
    /// For so many days.
    pub days: Option<u32>,
    /// The backup keeps them already: the TrueNAS with the copy, and for how many days.
    pub backup: Option<(String, u32)>,
    pub busy: bool,
}

/// `all` is None while they are read. `can_open`: SMB shows the dataset, so files can be taken back.
pub fn older(used: u64, older: u64, all: Option<&[Version]>, can_open: bool, days: u32, busy: bool, nights: &Nights) -> Sheet {
    let mut l = vec![];
    let now = used.saturating_sub(older);
    let part = |n: u64| if used == 0 { 0.0 } else { (n as f64 / used as f64) as f32 };
    l.push(Line::meters("space", ic::STORAGE, "", vec![
        Meter { name: "Files now".into(), text: size(now), part: part(now), bad: false },
        Meter { name: "Used by snapshots".into(), text: size(older), part: part(older), bad: false },
    ]));
    l.push(Line::hint("how", if can_open { "Open shows the snapshot in File Explorer. Copy from there what you want back." } else { "Turn SMB on for this dataset to open snapshots in File Explorer." }));
    let about = match (&nights.backup, nights.days) {
        (Some((on, days)), None) => format!("The backup to {on} takes one each night already and keeps it for {days} days"),
        _ => "At 01:00 by the clock of the TrueNAS. Brings back what was deleted or changed, but doesn’t help when the pool is lost".into(),
    };
    l.push(Line::switch("night", ic::CLOCK, "Nightly Snapshots", about, nights.days.is_some()).off(nights.busy || nights.days.is_none() && nights.backup.is_some()));
    if let Some(days) = nights.days {
        let mut all: Vec<u32> = STAYS.iter().copied().chain([days]).collect();
        all.sort_unstable();
        all.dedup();
        l.push(Line::choice("nights", ic::CLOCK, "Keep For", "Deleted files need their space until then", all.iter().map(|d| format!("{d} Days")).collect(), all.iter().position(|d| *d == days).unwrap_or(0)).off(nights.busy));
    }
    section(&mut l, "Snapshots", "Deleting one frees only what no other snapshot uses. Your files stay as they are");
    match all {
        None => l.push(Line::row("reading", ic::CLOCK, "Reading the Snapshots…", "")),
        Some([]) => l.push(Line::row("none", ic::CHECK, "None", "This dataset has no snapshots")),
        Some(all) => l.extend(super::health::groups(all).into_iter().map(|(made, g)| match (made, &g[..]) {
            (Made::Nightly | Made::Night | Made::Schedule, [first, .., last]) => {
                let sum: u64 = g.iter().map(|v| v.used).sum();
                let _ = first;
                Line::row(&format!("group {made:?}"), if made == Made::Nightly { ic::SHIELD } else { ic::CLOCK }, made.together(), format!("Use {}. {} snapshots, the oldest of {}", size(sum), g.len(), day(last.at))).opens()
            }
            (_, g) => version(g[0], days, can_open, busy),
        })),
    }
    section(&mut l, "For All Datasets", "");
    l.push(Line::choice("keep", ic::CLOCK, "Keep Snapshots of Crawlspace", "Those taken before permissions change, on all datasets", KEEP.iter().map(|d| keep_text(*d)).collect(), KEEP.iter().position(|d| *d == days).unwrap_or(1)));
    Sheet { title: "Snapshots".into(), lines: l, ..Default::default() }
}

fn version(v: &Version, days: u32, can_open: bool, busy: bool) -> Line {
    let (made, icon) = (v.made(), if v.made() == Made::Before { ic::KEY } else { ic::CAMERA });
    let by = match made {
        Made::Before => match v.goes(days) {
            Some(at) => format!("by Crawlspace. Goes on {}", day(at)),
            None => "by Crawlspace. Stays until you delete it".into(),
        },
        Made::Nightly => "for the backup".into(),
        Made::Night => "nightly snapshot".into(),
        Made::Schedule => "by a snapshot task in TrueNAS".into(),
        Made::Hand => "made in TrueNAS. Stays until you delete it".into(),
    };
    let by = if v.held { format!("{by}. Something still needs it") } else { by };
    let row = Line::row(&format!("version {}", v.id), icon, if made.comes_and_goes() { upper(&when(v.at)) } else { v.title() }, format!("{}. {}, {by}", holds(v.used), upper(&when(v.at))));
    let row = if v.held { row } else { row.act("Delete").ask(if made == Made::Nightly { "Delete this snapshot? If it is the last one that the backup has too, the next replication sends everything again." } else { "Delete this snapshot? What is only in it is gone for good." }, "Delete") };
    (if can_open { row.other("Open") } else { row }).off(busy)
}

/// Those that come and go by themselves, one by one.
pub fn versions(made: Made, all: &[Version], days: u32, can_open: bool, busy: bool) -> Sheet {
    let mut all: Vec<&Version> = all.iter().filter(|v| v.made() == made).collect();
    all.sort_by_key(|v| std::cmp::Reverse(v.at));
    Sheet { title: made.together().into(), lines: all.into_iter().map(|v| version(v, days, can_open, busy)).collect(), ..Default::default() }
}

// ---------------------------------------------------------------- a machine

/// How much a machine uses now. `disk`: what Ubuntu says of its first drive.
pub fn live(m: &Machine, disk: Option<&Space>, limit: u32) -> Option<Line> {
    let (cpu, memory) = m.used?;
    let mut all = vec![processor(cpu, Some(m.cpus)), meter("Memory", memory, m.memory, 101)];
    all.extend(disk.filter(|d| d.total > 0).map(|d| meter("Disk", d.used, d.total, limit)));
    Some(Line::meters("live", ic::PULSE, "", all))
}

/// On the page of a machine: its hardware, and what there is to go back to.
pub fn machine_hardware(look: Option<&Look>) -> Vec<Line> {
    vec![Line::row("hardware", ic::CHIP, "Hardware", look.map_or("Its processors, memory and disks".into(), |l| l.hardware.about())).opens()]
}

pub fn machine_kept(look: Option<&Look>) -> Vec<Line> {
    let taken = look.map_or("To go back after a change".into(), |l| match l.snapshots.first() {
        None => "None now. Crawlspace takes one before updates".to_string(),
        Some(s) if l.snapshots.len() == 1 => format!("1, of {}", when(s.at)),
        Some(s) => format!("{}, the last {}", l.snapshots.len(), when(s.at)),
    });
    let mut backups = Line::row("backups", ic::SHIELD, "Backups", "On another storage").opens();
    if let Some(l) = look {
        let last = l.backups.first().map(|b| format!("The last one is of {}", when(b.at)));
        let days = l.backups.first().map(|b| (chrono::Utc::now().timestamp() - b.at) / (24 * 3600));
        backups.sub = match (&l.nightly, last) {
            _ if l.backup_stores.is_empty() => "There is no place for backups yet".into(),
            (Some((_, at)), last) => format!("Each night at {at}. {}", last.unwrap_or("The first one is still to come".into())),
            (None, Some(last)) => format!("Only by hand. {last}"),
            (None, None) => "None yet".into(),
        };
        backups = match (&l.nightly, days) {
            (Some(_), Some(d)) if d >= 2 => backups.state(BAD, format!("{d} days old")),
            (Some(_), Some(_)) => backups.state(GOOD, "Good"),
            _ => backups,
        };
    }
    vec![Line::row("snapshots", ic::CAMERA, "Snapshots", taken).opens(), backups]
}

fn gb(n: u64) -> String {
    if n >= 1024 && n % 1024 == 0 { format!("{} TB", n / 1024) } else { format!("{n} GB") }
}

/// The choices for processors on a host with so many.
pub fn cpu_choices(now: u32, host: u32) -> Vec<u32> {
    let most = host.max(now).max(1);
    (1..=most).filter(|n| *n <= 16 || n % 4 == 0 || *n == now || *n == most).collect()
}

/// In MB. What it has is always among them, also when it is no whole number of GB.
pub fn memory_choices(now: u64, host: u64) -> Vec<u64> {
    let most = (host >> 30).max(1);
    let mut all: Vec<u64> = amounts(1, most, &MEMORY).into_iter().map(|g| g * 1024).chain([now]).collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn disk_name(h: &Hardware, slot: &str) -> String {
    format!("Disk {}", h.disks.iter().position(|d| d.slot == slot).unwrap_or(0) + 1)
}

/// `message`: what is wrong with the processors that were typed. `can_pin`: the server lets the
/// app set them.
pub fn hardware(look: &Look, node: &str, vmid: u32, wish: &Wish, memory_used: Option<u64>, drive: Option<&Space>, can_pin: bool, busy: Option<&str>) -> Sheet {
    let h = &look.hardware;
    let working = busy.is_some();
    let cpus = cpu_choices(h.cpus, look.host_cpus);
    let memory = memory_choices(h.memory, look.host_memory);
    let mut l = vec![Line::choice("cpus", ic::CHIP, "Processors", if look.host_cpus > 0 { format!("{node} has {}", look.host_cpus) } else { String::new() }, cpus.iter().map(u32::to_string).collect(), cpus.iter().position(|n| *n == wish.cpus).unwrap_or(0))];
    l.push(Line::typed("affinity", ic::CHIP, "CPU Affinity", if can_pin { format!("Which processors of {node}, such as 0-5. Empty means all") } else { format!("Which processors of {node}. Copy the command on the Connections page and run it again to change this") }, &wish.affinity).off(!can_pin));
    let uses = memory_used.map(|u| format!("It uses {} now", of(u, h.memory << 20)));
    let free = (look.host_free > 0).then(|| format!("{node} has {} free", size(look.host_free)));
    l.push(Line::choice("memory", ic::PULSE, "Memory", uses.into_iter().chain(free).collect::<Vec<_>>().join(". "), memory.iter().map(|m| size(m << 20)).collect(), memory.iter().position(|m| *m == wish.memory).unwrap_or(0)));
    l.push(Line::switch("onboot", ic::POWER, "Start with the Host", "Comes back by itself after a power cut", wish.onboot));
    section(&mut l, "Disks", "");
    for (i, d) in h.disks.iter().enumerate() {
        let used = drive.filter(|_| i == 0).map(|s| format!(", {} used", size(s.used))).unwrap_or_default();
        l.push(Line::row(&format!("disk {}", d.slot), ic::STORAGE, disk_name(h, &d.slot), format!("{} on {}{used}", size(d.size), d.storage)).opens());
    }
    if h.disks.is_empty() {
        l.push(Line::row("no disk", ic::STORAGE, "No Disk", ""));
    }
    section(&mut l, "More", "");
    match h.certificates {
        Certificates::Old => l.push(
            Line::row("certificates", ic::SHIELD, "Secure Boot Certificates", "The old ones. It is off for a moment to get the new ones")
                .state(LOOK, "Old")
                .act("Renew")
                .ask(if h.windows { "Shut it down, renew them, and start it again? Crawlspace can't see whether this Windows uses BitLocker. If it does, pause BitLocker first, or it asks for its recovery key." } else { "Shut it down, renew them, and start it again?" }, "Renew"),
        ),
        Certificates::New => l.push(Line::row("certificates", ic::SHIELD, "Secure Boot Certificates", "The new ones, of 2023").state(GOOD, "Good")),
        Certificates::None => {}
    }
    if !look.hosts.is_empty() {
        let names = look.hosts.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(" or ");
        l.push(Line::row("host", ic::SERVER, "Host", format!("On {node}. It can migrate to {names}")).opens());
    }
    l.push(Line::row("number", ic::TAG, "VM ID", vmid.to_string()).opens());
    l.iter_mut().for_each(|r| r.off |= working);
    let dirty = *wish != Wish::of(h);
    let restarts = look.running && (wish.cpus != h.cpus || wish.memory != h.memory || wish.affinity != h.affinity);
    Sheet {
        title: "Hardware".into(),
        save: if restarts { "Save and Restart" } else { "Save" }.into(),
        also: if restarts { "Save" } else { "" }.into(),
        save_ready: dirty && !working,
        dirty,
        note: busy.map(String::from).unwrap_or_else(|| if look.running { "Processors and memory count from the next restart.".into() } else { String::new() }),
        lines: l,
        ..Default::default()
    }
}

/// In GB. The first is the size that it has.
pub fn size_choices(now: u64) -> Vec<u64> {
    let have = now.div_ceil(1 << 30);
    std::iter::once(have).chain(SIZES.iter().copied().filter(|g| *g > have)).collect()
}

/// `to`: which size and which storage are picked, 0 as it is.
pub fn disk(look: &Look, slot: &str, to: (usize, usize), ubuntu: bool, busy: Option<&str>) -> Sheet {
    let h = &look.hardware;
    let Some(d) = h.disks.iter().find(|d| d.slot == slot) else { return Sheet { title: "Disk".into(), ..Default::default() } };
    let first = h.disks.first().is_some_and(|f| f.slot == slot);
    let others: Vec<&Store> = look.stores.iter().filter(|s| s.name != d.storage).collect();
    let free = look.stores.iter().find(|s| s.name == d.storage).map(|s| format!(". {} has {} free", s.name, size(s.free))).unwrap_or_default();
    let about = if ubuntu && first { "It can only grow, and Ubuntu uses the new room right away" } else { "It can only grow. Make the partition larger in the machine afterwards" };
    let sizes = size_choices(d.size).into_iter().enumerate().map(|(i, g)| if i == 0 { "As It Is".into() } else { gb(g) }).collect();
    let places = std::iter::once("As It Is".to_string()).chain(others.iter().map(|s| format!("{}, {} free", s.name, size(s.free)))).collect();
    let mut l = vec![Line::choice("size", ic::RESIZE, "Size", format!("{} now. {about}{free}", size(d.size)), sizes, to.0), Line::choice("storage", ic::STORAGE, "Where It Is", format!("On {} now. {}", d.storage, if others.is_empty() { "There is no other storage for disks on this host" } else { "The copy there goes once the new one is complete" }), places, to.1)];
    l.iter_mut().for_each(|r| r.off = busy.is_some());
    let dirty = to != (0, 0);
    Sheet { title: disk_name(h, slot), save: "Save".into(), save_ready: dirty && busy.is_none(), dirty, note: busy.unwrap_or("The machine stays on while its disk grows or moves.").into(), lines: l, ..Default::default() }
}

/// `typed` and what is known of it: None while that is asked.
pub fn number(look: &Look, vmid: u32, typed: &str, free: Option<bool>, busy: Option<&str>) -> Sheet {
    let number = super::create::valid_number(typed).filter(|n| *n != vmid);
    let plan = look.hardware.renumber();
    let about = match (number, free) {
        _ if typed.trim().is_empty() || typed.trim() == vmid.to_string() => format!("{vmid} now"),
        (None, _) => format!("{vmid} now. Type a number from 100 to 999999999"),
        (Some(n), Some(true)) => format!("{vmid} now. {n} is free"),
        (Some(n), Some(false)) => format!("{vmid} now. {n} is taken already"),
        (Some(_), None) => format!("{vmid} now"),
    };
    let mut l = vec![Line::typed("number", ic::TAG, "VM ID", about, typed).off(busy.is_some() || plan.is_err()).bad(free == Some(false) && number.is_some())];
    if let Err(why) = &plan {
        l.push(Line::row("can't", ic::INFO, "Its Number Can’t Change", why).bad(true));
        return Sheet { title: "VM ID".into(), lines: l, ..Default::default() };
    }
    section(&mut l, "What Will Change", "When you press the button, in this order");
    if !look.snapshots.is_empty() {
        let n = look.snapshots.len();
        l.push(Line::row("1", ic::CAMERA, if n == 1 { "Delete Its Snapshot".into() } else { format!("Delete Its {n} Snapshots") }, "Proxmox can’t take them along. Backups stay under the old number"));
    }
    let new = number.map_or("a Machine".to_string(), |n| format!("VM {n}"));
    l.push(Line::row("2", ic::TAG, format!("Make {new} with the Same Settings"), "The same name, MAC address and processors, so its IP address and DNS name stay"));
    l.push(Line::row("3", ic::STORAGE, "Hand Its Disks Over", format!("Nothing is copied. If a step fails, VM {vmid} gets them back")));
    Sheet {
        title: "VM ID".into(),
        save: if look.running { "Shut Down and Change" } else { "Change" }.into(),
        save_ready: number.is_some() && free == Some(true) && busy.is_none(),
        dirty: !typed.trim().is_empty() && typed.trim() != vmid.to_string(),
        note: busy.unwrap_or(if look.running { "It starts again with the new ID." } else { "" }).into(),
        lines: l,
        ..Default::default()
    }
}

/// To another host: which host and which storage there are picked.
pub fn move_to(look: &Look, node: &str, to: (usize, usize), busy: Option<&str>) -> Sheet {
    let hosts: Vec<String> = look.hosts.iter().map(|(n, _)| n.clone()).collect();
    let here: Vec<&str> = look.hardware.disks.iter().map(|d| d.storage.as_str()).collect();
    let stores = look.hosts.get(to.0).map(|(_, s)| s.as_slice()).unwrap_or_default();
    // (with the same names over there, each disk can stay where its name says)
    let same = !here.is_empty() && here.iter().all(|h| stores.iter().any(|s| s.name == *h));
    let mut places: Vec<String> = stores.iter().map(|s| format!("{}, {} free", s.name, size(s.free))).collect();
    if same {
        places.insert(0, "The Same as Here".into());
    }
    let none = places.is_empty();
    let mut l = vec![
        Line::choice("to", ic::SERVER, "Host", format!("On {node} now"), hosts, to.0),
        Line::choice("there", ic::STORAGE, "Its Disks", if none { "That host has no storage for disks" } else { "Where they go on that host" }, places, to.1),
    ];
    if look.hardware.raw.contains_key("affinity") {
        l.push(Line::row("affinity", ic::INFO, "CPU Affinity Stays", format!("It keeps the processors {}. Look at Hardware afterwards if the other host has fewer", look.hardware.affinity)));
    }
    l.iter_mut().for_each(|r| r.off = busy.is_some());
    Sheet { title: "Host".into(), save: "Migrate".into(), save_ready: busy.is_none() && !none && !look.hosts.is_empty(), note: busy.unwrap_or(if look.running { "It stays on while it migrates. Its disks are copied, which can take long." } else { "Its disks are copied, which can take long." }).into(), lines: l, ..Default::default() }
}

/// The storage that is picked on that page: None keeps the names.
pub fn move_storage(look: &Look, to: (usize, usize)) -> Option<(String, Option<String>)> {
    let (host, stores) = look.hosts.get(to.0)?;
    let same = !look.hardware.disks.is_empty() && look.hardware.disks.iter().all(|d| stores.iter().any(|s| s.name == d.storage));
    match (same, to.1) {
        (true, 0) => Some((host.clone(), None)),
        (same, i) => Some((host.clone(), Some(stores.get(i - same as usize)?.name.clone()))),
    }
}

// ---------------------------------------------------------------- snapshots and backups

pub struct Kept<'a> {
    pub look: &'a Look,
    /// The name for a new snapshot, while one is typed.
    pub naming: Option<&'a str>,
    pub storage: usize,
    /// The app may set up the nightly backup.
    pub can_plan: bool,
    /// A backup of it that runs now (backups::run_line).
    pub running: Option<Line>,
    pub busy: Option<&'a str>,
}

fn snapshot(s: &Snapshot) -> Line {
    let by = if s.is_ours() { "by Crawlspace" } else { "by you" };
    Line::row(&format!("snapshot {}", s.name), ic::CAMERA, s.title(), format!("{}, {by}. {}", upper(&when(s.at)), s.stays())).act("Roll Back").ask(format!("Roll back to {}? What changed on this machine since then is lost. Files on a TrueNAS stay as they are", when(s.at)), "Go Back").other("Delete")
}

fn backup(b: &Backup) -> Line {
    Line::row(&format!("backup {}", b.id), ic::SHIELD, upper(&when(b.at)), format!("{} on {}{}", size(b.size), b.id.split(':').next().unwrap_or_default(), if b.protected { ". Protected" } else { "" })).act("Restore").ask(format!("Put the whole machine back to {}? Its disks of now are replaced, and it is off until that is done", when(b.at)), "Restore")
}

pub fn snapshots(k: &Kept) -> Sheet {
    let look = k.look;
    let mut l = vec![Line::heading("head Snapshots", "Kept Now", "To go back after a change. They are on the same storage as the machine")];
    if k.naming.is_none() {
        l[0].action = "Take One".into();
        l[0].text = "Take a Snapshot".into();
    }
    if let Some(n) = k.naming {
        l.push(Line::typed("name", ic::CAMERA, "Name of the New Snapshot", "Such as before-new-database", n));
        l.push(Line::row("take", ic::CHECK, "Take It Now", if n.is_empty() || snapshot_name(n).is_some() { "The machine stays on" } else { "Begin with a letter, and use letters, digits, - and _ only" }).bad(!n.is_empty() && snapshot_name(n).is_none()).act("Take").first().other("Cancel").off(snapshot_name(n).is_none()));
    }
    if look.snapshots.is_empty() && k.naming.is_none() {
        l.push(Line::row("no snapshot", ic::CAMERA, "No Snapshots", "Crawlspace takes one before updates"));
    }
    l.extend(look.snapshots.iter().map(snapshot));
    l.iter_mut().for_each(|r| r.off |= k.busy.is_some());
    Sheet { title: "Snapshots".into(), note: k.busy.unwrap_or_default().into(), lines: l, ..Default::default() }
}

pub fn backups(k: &Kept) -> Sheet {
    let look = k.look;
    let mut l = vec![Line::heading("head Backups", "Kept Now", "On another storage, also for when the host is gone")];
    if look.backup_stores.is_empty() {
        l.push(Line::row("no store", ic::SHIELD, "No Place for Backups Yet", "Add a storage for backups in Proxmox, such as your backup server, and it appears here"));
    } else {
        l[0].action = "Back Up Now".into();
        l[0].text = "Back Up Now".into();
        if look.backups.is_empty() {
            l.push(Line::row("no backup", ic::SHIELD, "No Backup Yet", ""));
        }
        l.extend(look.backups.iter().map(backup));
        section(&mut l, "Each Night", "");
        let r = Line::switch("nightly", ic::CLOCK, "Back Up Each Night", if k.can_plan { format!("At 03:00, while the machine stays on. Kept for {NIGHTS} days") } else { "Copy the command on the Connections page and run it again to use this".into() }, look.nightly.is_some());
        l.push(r.off(!k.can_plan));
        if look.backup_stores.len() > 1 {
            l.push(Line::choice("storage", ic::STORAGE, "Where", "The storage for its backups", look.backup_stores.clone(), k.storage));
        }
    }
    l.iter_mut().for_each(|r| r.off |= k.busy.is_some());
    // (this one can be stopped, also while it is what keeps the rest busy)
    if let Some(run) = &k.running {
        l[0].off = true;
        l.insert(1, run.clone());
    }
    Sheet { title: "Backups".into(), note: k.busy.unwrap_or_default().into(), lines: l, ..Default::default() }
}

// ---------------------------------------------------------------- one Proxmox host

pub struct OneHost<'a> {
    pub host: &'a Host,
    pub node: &'a Node,
    /// Whether Crawlspace can open SSH there.
    pub can_ssh: bool,
    pub limit: u32,
}

pub fn host_name(h: &Host, node: &str) -> String {
    if h.reading.nodes.len() > 1 { node.into() } else { h.name.clone() }
}

pub fn host(o: &OneHost) -> Sheet {
    let (h, n) = (o.host, o.node);
    let several = h.reading.nodes.len() > 1;
    let up = if n.uptime > 0 { format!(", on for {}", since(n.uptime)) } else { String::new() };
    let address = h.ssh_name(&n.name).or(n.address.clone()).unwrap_or_else(|| h.address.split(':').next().unwrap_or_default().into());
    let cluster = if h.reading.cluster.is_empty() { String::new() } else { format!(". In the cluster {}", h.reading.cluster) };
    let mut first = Line::row("proxmox", ic::SERVER, format!("Proxmox {}", h.reading.version), if n.online { format!("{address}{up}{cluster}") } else { format!("{address} is off or does not answer{cluster}") }).bad(!n.online).act("Open Web Page");
    if o.can_ssh && n.online {
        first = first.other("Open SSH");
    }
    let mut l = vec![first];
    if n.online {
        l.push(Line::meters("live", ic::PULSE, "", vec![processor(n.cpu, (n.cpus > 0).then_some(n.cpus)), meter("Memory", n.memory_used, n.memory, 95)]));
        let (title, about) = if n.updates > 0 { (count(n.updates as usize, "Update", "Updates"), "Of Proxmox itself. The machines on it stay on") } else { ("Updates".into(), "None is known. Of Proxmox itself") };
        l.push(Line::row(&format!("node {}/{}", h.id, n.name), ic::DOWNLOAD, title, about).opens());
    }
    if !n.stores.is_empty() {
        section(&mut l, "Storage", "");
        l.extend(n.stores.iter().map(|s| Line::meters(&format!("store {}", s.name), ic::STORAGE, &s.name, vec![meter("Used", s.used, s.total, o.limit)])));
    }
    section(&mut l, "Machines", "");
    if n.online {
        l.last_mut().unwrap().action = "Add".into();
        l.last_mut().unwrap().text = "Add a Machine".into();
    }
    let mut all: Vec<&Machine> = h.reading.machines.iter().filter(|m| !several || m.node == n.name).collect();
    all.sort_by_key(|m| (m.name.to_lowercase(), m.vmid));
    if all.is_empty() {
        l.push(Line::row("no machine", ic::DESKTOP, "No Machines", "None is on this host"));
    }
    l.extend(all.into_iter().map(|m| {
        let (dot, text) = h.state(m);
        Line::row(&format!("machine {}/{}", h.whole(), m.vmid), ic::DESKTOP, &m.name, format!("{}, {} memory", count(m.cpus as usize, "processor", "processors"), size(m.memory))).state(dot as i32, text).opens()
    }));
    let (state, text) = match n {
        n if !n.online => (BAD, "No answer".into()),
        n if n.updates > 0 => (LOOK, count(n.updates as usize, "update", "updates")),
        _ => (GOOD, "Running".into()),
    };
    Sheet { title: host_name(h, &n.name), state, state_text: text, tools: vec!["Check Now".into()], lines: l, ..Default::default() }
}

// ---------------------------------------------------------------- the settings

/// What the rows of the page Settings say.
#[derive(Default)]
pub struct Set<'a> {
    pub hosts: &'a [Host],
    /// How many TrueNAS servers there are, and how many of them answer.
    pub nas: (usize, usize),
    /// None: it is not set up. Else whether it answers, as far as known.
    pub unifi: Option<Option<bool>>,
    pub weekly: bool,
    pub warn: Warn,
    pub autostart: bool,
    pub look: String,
    /// What is known of a new version.
    pub update: String,
    pub newer: bool,
    pub version: &'a str,
}

fn and(all: Vec<String>) -> String {
    match all.split_last() {
        Some((last, more)) if !more.is_empty() => format!("{} and {last}", more.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

pub fn settings(s: &Set) -> Sheet {
    use super::machines::Link;
    let mut l = vec![];
    section(&mut l, "Servers", "");
    let all: Vec<&Host> = super::machines::shown(s.hosts).collect();
    let clusters = all.iter().filter(|h| !h.reading.cluster.is_empty()).count();
    let mut parts = vec![];
    if clusters > 0 {
        parts.push(count(clusters, "Proxmox cluster", "Proxmox clusters"));
    }
    if all.len() > clusters {
        parts.push(count(all.len() - clusters, "Proxmox host", "Proxmox hosts"));
    }
    if s.nas.0 > 0 {
        parts.push(format!("{} TrueNAS", s.nas.0));
    }
    parts.extend(s.unifi.map(|_| "UniFi".to_string()));
    let off = all.iter().filter(|h| matches!(h.link, Link::Failed(_))).count() + s.nas.0 - s.nas.1.min(s.nas.0) + (s.unifi == Some(Some(false))) as usize;
    let r = Line::row("page 2", ic::PLUG, "Connections", if parts.is_empty() { "None yet. Add a Proxmox host to begin".into() } else { and(parts.clone()) }).opens();
    l.push(match off {
        _ if parts.is_empty() => r,
        0 if all.iter().any(|h| h.link == Link::Connecting) => r.state(LOOK, "Connecting…"),
        0 => r.state(GOOD, "All connected"),
        n => r.state(BAD, format!("{n} not connected")),
    });
    l.push(Line::row("page 14", ic::DESKTOP, "Machine Defaults", format!("Names and addresses of new machines, the user and key of Ubuntu servers. Weekly updates are {}", if s.weekly { "on" } else { "off" })).opens());
    let w = &s.warn;
    let on = [w.space, w.shares, w.backups, w.health, w.hosts, w.apps].iter().filter(|o| **o).count();
    let which = match on { 6 => "All on".into(), 0 => "All off".to_string(), n => format!("{n} of 6 on") };
    l.push(Line::row("page 15", ic::WARNING, "Warnings", if w.space { format!("{which}. Low space from {}%", w.limit) } else { which }).opens());
    section(&mut l, "Crawlspace", "");
    l.push(Line::row("page 3", ic::GEAR, "General", format!("{}, and the settings file", if s.autostart { "Starts with Windows" } else { "Does not start with Windows" })).opens());
    l.push(Line::row("page 4", ic::COLOR, "Appearance", &s.look).opens());
    let r = Line::row("page 9", ic::SYNC, "Updates", open_end(&s.update)).opens();
    l.push(if s.newer { r.state(LOOK, "New version") } else { r });
    l.push(Line::row("page 5", ic::INFO, "About", format!("Crawlspace {}, its logs, licenses and how to report a problem", s.version)).opens());
    Sheet { title: "Settings".into(), lines: l, ..Default::default() }
}

// ---------------------------------------------------------------- one app

pub struct OneApp<'a> {
    pub app: &'a App,
    pub details: Option<&'a Details>,
    /// The name of the server in DNS.
    pub host: &'a str,
    /// The name of the server.
    pub server: &'a str,
    /// Its shares: folder, where it is from, and whether it is mounted.
    pub shares: &'a [(String, String, bool)],
    /// The others of its group.
    pub group: &'a [&'a App],
    pub follow: bool,
    pub copied: bool,
    pub busy: Option<&'a str>,
}

/// Dot and word.
fn app_state(a: &App) -> (i32, &'static str) {
    let dot = match a.state {
        AppState::On if !a.sick => GOOD,
        AppState::Failed | AppState::On | AppState::Lost => BAD,
        AppState::Busy => LOOK,
        _ => IDLE,
    };
    (dot, a.state_text())
}

pub fn app_key(a: &App) -> String {
    format!("app {} {}", if a.kind == AppKind::Container { 1 } else { 0 }, a.id)
}

/// The address of its web page. One with several ports gets the lowest that is not for something else.
pub fn web(host: &str, a: &App) -> Option<String> {
    // (21 to 25, 53 and so on never are one)
    let port = a.ports.iter().filter(|p| ![21, 22, 23, 25, 53, 110, 111, 139, 143, 445, 993, 995, 1883, 3306, 5432, 6379, 27017].contains(*p)).min_by_key(|p| (**p == 443, **p))?;
    Some(match port {
        443 => format!("https://{host}"),
        80 => format!("http://{host}"),
        8443 | 9443 => format!("https://{host}:{port}"),
        p => format!("http://{host}:{p}"),
    })
}

pub fn app(o: &OneApp) -> Sheet {
    let a = o.app;
    let container = a.kind == AppKind::Container;
    let none = Details::default();
    let d = o.details.unwrap_or(&none);
    let now = chrono::Utc::now().timestamp();
    let sub = match a.state {
        AppState::On if d.since > 0 && d.since <= now => format!("Running for {}", since((now - d.since) as u64)),
        _ => a.details(),
    };
    let mut power = Line::row("power", ic::POWER, "Power", sub).bad(matches!(a.state, AppState::Failed | AppState::Lost));
    let words: Vec<&str> = a.powers().iter().map(|p: &Power| p.word()).collect();
    power.action = words.first().copied().unwrap_or_default().into();
    power.other = words.get(1).copied().unwrap_or_default().into();
    let mut l = vec![power];
    if let Some(w) = web(o.host, a) {
        l.push(Line::row("web", ic::GLOBE, "Web Page", w.split_once("://").map_or(w.as_str(), |(_, r)| r)).act("Open").first().off(a.state != AppState::On));
    }
    if container && d.made > 0 {
        let yours = format!("Yours is of {}", day(d.made));
        l.push(match d.newer {
            Some(true) => Line::row("image", ic::DOWNLOAD, "A New Version Is There", format!("Of {}. {yours}", a.about)).act("Update").ask("Update it now? It stops for a moment. If the new one does not start, the old one comes back", "Update"),
            Some(false) => Line::row("image", ic::CHECK, "Up to Date", format!("{}. {yours}", a.about)),
            None => Line::row("image", ic::DOWNLOAD, "Version", format!("{}. {yours}. Nobody knows whether there is a newer one", a.about)),
        });
    }
    if !a.vanishes && a.state != AppState::Lost {
        l.push(Line::switch("boot", ic::SERVER, "Start with the Server", "Also after an update or a power cut", a.boot));
    }
    let uses: Vec<&(String, String, bool)> = o.shares.iter().filter(|(at, ..)| d.uses.iter().any(|u| u == at || u.starts_with(&format!("{at}/")))).collect();
    if !uses.is_empty() || !o.group.is_empty() {
        section(&mut l, "What It Uses", "");
        l.extend(uses.iter().map(|(at, from, on)| Line::row(&format!("share {at}"), ic::SHARE, at, from).state(if *on { GOOD } else { BAD }, if *on { "Mounted" } else { "Not mounted" }).opens()));
        l.extend(o.group.iter().map(|g| {
            let (dot, word) = app_state(g);
            Line::row(&app_key(g), if g.kind == AppKind::Container { ic::BOX } else { ic::APPS }, g.name(), g.details()).state(dot, word).opens()
        }));
    }
    l.iter_mut().for_each(|r| r.off |= o.busy.is_some());
    // (it also works while something is done there)
    let after = l.iter().position(|r| r.key == "web").unwrap_or(0) + 1;
    l.insert(after, Line::row("server", ic::SERVER, "Server", o.server).act("Open SSH"));
    section(&mut l, "Log", if o.follow { "New lines appear by themselves" } else { "The last lines that it wrote" });
    let head = l.last_mut().unwrap();
    head.action = if o.follow { "Stop Following" } else { "Follow" }.into();
    head.other = if o.copied { "Copied" } else { "Copy" }.into();
    l.push(Line::log("log", if o.details.is_none() { "Reading…".into() } else if d.log.is_empty() { "It wrote nothing.".to_string() } else { d.log.join("\n") }));
    let (state, word) = app_state(a);
    Sheet { title: a.name().into(), state, state_text: word.into(), note: o.busy.unwrap_or_default().into(), lines: l, ..Default::default() }
}

// ---------------------------------------------------------------- weekly updates

/// `servers`: user@host, name, and whether it is on Proxmox.
pub fn weekly(w: &Weekly, servers: &[(String, String, bool)], snapshots: bool, next: &str) -> Sheet {
    let mut l = vec![Line::switch("on", ic::SYNC, "Update Servers Each Week", if w.on { format!("{next}. If this PC is off then, it starts when Crawlspace is open again") } else { "If this PC is off then, it starts when Crawlspace is open again".into() }, w.on)];
    l.push(Line::choice("day", ic::CLOCK, "Day", "", DAYS.iter().map(|d| d.to_string()).collect(), w.day.min(6) as usize).off(!w.on));
    l.push(Line::choice("hour", ic::CLOCK, "Time", "On this PC’s clock", (0..24).map(|h| format!("{h:02}:00")).collect(), w.hour.min(23) as usize).off(!w.on));
    l.push(Line::switch("restart", ic::RESTART, "Restart If Needed", "One server after another. It stops if one does not come back", w.restart).off(!w.on));
    section(&mut l, "Servers", "");
    if servers.is_empty() {
        l.push(Line::row("none", ic::SERVER, "No Ubuntu Servers", "They appear here once Crawlspace knows them"));
    }
    for (target, name, proxmox) in servers {
        let mut about = w.done.get(target).map_or("Not done yet".to_string(), |d| format!("Last time {}. {}", day(d.at), open_end(&d.text)));
        if !proxmox {
            about += ". Not on Proxmox, so without a snapshot";
        } else if !snapshots {
            about += ". Without a snapshot, as set under Machine Defaults";
        }
        let failed = w.done.get(target).is_some_and(|d| d.failed);
        l.push(Line::choice(&format!("server {target}"), ic::SERVER, name, about, vec!["Each Week".into(), "By Hand".into()], !w.takes(target) as usize).off(!w.on).bad(failed));
    }
    Sheet { title: "Weekly Updates".into(), lines: l, ..Default::default() }
}

/// The updates of a Proxmox host itself.
pub struct NodeUpdates<'a> {
    pub name: &'a str,
    /// None while it is asked.
    pub packages: Option<Result<Vec<String>, String>>,
    pub restart: bool,
    pub log: &'a [String],
    pub busy: Option<&'a str>,
}

pub fn node(n: &NodeUpdates) -> Sheet {
    let mut l = vec![];
    match &n.packages {
        None => l.push(Line::row("asking", ic::CLOCK, "Asking for Updates…", "This can take a minute")),
        Some(Err(why)) => l.push(Line::row("updates", ic::DOWNLOAD, "Updates Not Known", why).bad(true)),
        Some(Ok(p)) if p.is_empty() => l.push(Line::row("updates", ic::CHECK, "Up to Date", "No updates for this host").state(GOOD, "Good")),
        Some(Ok(p)) => l.push(
            Line::row("updates", ic::DOWNLOAD, count(p.len(), "Update", "Updates"), "The machines on it stay on. It is not restarted by itself")
                .act("Install")
                .ask(format!("Install {} on {}? Its machines stay on", count(p.len(), "update", "updates"), n.name), "Install")
                .first()
                .off(n.busy.is_some()),
        ),
    }
    if n.restart {
        l.push(Line::row("restart", ic::RESTART, "A Restart Is Needed", "For its new kernel. Shut its machines down first, then restart it on the Proxmox web page").state(LOOK, "Needs a look"));
    }
    if !n.log.is_empty() {
        section(&mut l, "What It Did", "The last lines that the host wrote");
        l.push(Line::log("log", n.log.join("\n")));
    }
    if let Some(Ok(p)) = &n.packages {
        if !p.is_empty() {
            section(&mut l, "Packages", "");
            l.push(Line::log("packages", p.join("\n")));
        }
    }
    Sheet { title: format!("{} Updates", n.name), note: n.busy.unwrap_or_default().into(), lines: l, ..Default::default() }
}

/// The limit of the warnings, or none that is ever reached.
pub fn limit(w: &Warn) -> u32 {
    if w.space { w.limit } else { 101 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::health;

    fn line<'a>(s: &'a Sheet, key: &str) -> &'a Line {
        s.lines.iter().find(|l| l.key == key).unwrap_or_else(|| panic!("{key} in {:#?}", s.lines.iter().map(|l| &l.key).collect::<Vec<_>>()))
    }

    pub fn look() -> Look {
        Look {
            hardware: Hardware::read(&crate::core::hardware::tests::config()),
            running: true,
            host_cpus: 16,
            host_memory: 64 << 30,
            stores: vec![Store { name: "local-lvm".into(), free: 200 << 30 }, Store { name: "data".into(), free: 2 << 40 }],
            hosts: vec![("basement".into(), vec![Store { name: "fast".into(), free: 1 << 40 }])],
            snapshots: vec![Snapshot { name: "crawlspace-1".into(), at: 5, text: String::new() }, Snapshot { name: "mine".into(), at: 4, text: String::new() }],
            backup_stores: vec!["pbs".into()],
            ..Default::default()
        }
    }

    #[test]
    fn keys_are_there_once() {
        let l = look();
        let w = Wish::of(&l.hardware);
        let versions = health::demo_versions("tank/photos");
        let all = [
            hardware(&l, "attic", 101, &w, Some(5 << 30), None, true, None),
            disk(&l, "scsi0", (0, 0), true, None),
            number(&l, 101, "110", Some(true), None),
            move_to(&l, "attic", (0, 0), None),
            snapshots(&Kept { look: &l, naming: Some("x y"), storage: 0, can_plan: true, running: None, busy: None }),
            backups(&Kept { look: &l, naming: Some("x y"), storage: 0, can_plan: true, running: Some(Line::progress("run a/b", ic::DESKTOP, "x", "", Some(0.5)).act("Stop")), busy: Some("Backing up") }),
            older(640 << 30, 38 << 30, Some(&versions), true, 30, false, &Nights { days: Some(14), backup: None, busy: false }),
            weekly(&Weekly::default(), &[("a@b".into(), "b".into(), false)], true, ""),
            nas("nas.lan", &Reading { health: health::demo(), ..Default::default() }, &BTreeMap::new(), 80, true, &[], &[]),
        ];
        for s in all {
            let mut keys: Vec<&String> = s.lines.iter().map(|l| &l.key).collect();
            let n = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), n, "{}", s.title);
        }
    }

    #[test]
    fn the_button_of_a_pool_says_what_it_starts() {
        use super::super::health::Scrub;
        let of = |s: Option<Scrub>| {
            let (mut l, mut pool) = (vec![], health::demo().pools.remove(0));
            pool.scrub = s;
            scans(&mut l, &pool, &[]);
            l
        };
        let l = of(None);
        assert_eq!((l.len(), l[0].title.as_str(), l[0].action.as_str(), l[0].state_text.as_str()), (1, "Scrub", "Start Scrub", "Never"));
        let l = of(Some(Scrub { end: 1_080_000, percent: 100, ..Default::default() }));
        assert!(l[0].sub.starts_with("Reads all data in tank and repairs errors. Last: ") && l[0].sub.ends_with(", took 18 minutes. No errors"), "{}", l[0].sub);
        // after a rebuild: its row has no button, and the check says nothing of it
        let rebuild = Scrub { resilver: true, end: 3_600_000, percent: 100, ..Default::default() };
        let l = of(Some(rebuild.clone()));
        assert_eq!(l.iter().map(|l| (l.title.as_str(), l.action.as_str(), l.off)).collect::<Vec<_>>(), [("Resilver", "", false), ("Scrub", "Start Scrub", false)]);
        assert!(!l[1].sub.contains("Last") && l[1].state_text.is_empty());
        assert!(of(Some(Scrub { running: true, ..rebuild }))[1].off);
        assert_eq!(of(Some(Scrub { running: true, ..Default::default() }))[0].action, "");
    }

    #[test]
    fn an_app_leads_to_its_server() {
        let list = crate::net::ubuntu::demo("alex@media", &Default::default()).apps.unwrap();
        for a in &list {
            let page = app(&OneApp { app: a, details: None, host: "media.lan", server: "media-server", shares: &[], group: &[], follow: false, copied: false, busy: Some("Updating") });
            let row = page.lines.iter().find(|r| r.key == "server").unwrap();
            assert_eq!((row.sub.as_str(), row.action.as_str(), row.off), ("media-server", "Open SSH", false));
            assert!(page.lines[0].off);
        }
    }

    #[test]
    fn save_says_what_happens() {
        let l = look();
        let same = Wish::of(&l.hardware);
        let at = |w: &Wish| {
            let s = hardware(&l, "attic", 101, w, None, None, true, None);
            (s.save, s.also, s.save_ready)
        };
        assert_eq!(at(&same), ("Save".into(), String::new(), false));
        assert_eq!(at(&Wish { onboot: false, ..same.clone() }), ("Save".into(), String::new(), true));
        assert_eq!(at(&Wish { cpus: 6, ..same.clone() }), ("Save and Restart".into(), "Save".into(), true));
        let s = hardware(&l, "attic", 101, &same, None, None, true, None);
        assert_eq!((line(&s, "cpus").choice, line(&s, "memory").choices[line(&s, "memory").choice].as_str()), (3, "8 GB"));
        assert_eq!(size_choices(60 << 30), [60, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 2048, 4096, 8192, 16384]);
        assert_eq!(number(&l, 101, "110", Some(false), None).save_ready, false);
        assert_eq!(line(&number(&l, 101, "110", Some(true), None), "1").title, "Delete Its 2 Snapshots");
        assert_eq!(move_storage(&l, (0, 0)), Some(("basement".into(), Some("fast".into()))));
    }

    #[test]
    fn the_overview_counts_and_offers() {
        let item = Item { key: "app web x".into(), state: State::Bad, title: "x on web Has Stopped".into(), text: "It ended.".into(), place: Place::Machine("a/1".into()), action: "Restart", marks: Default::default() };
        let hosts = super::super::machines::demo();
        let s = overview(&Overview { running: vec![], items: std::slice::from_ref(&item), dismissed: &[], busy: &[], windows: &[], certificates: &[("a/2".into(), "desk".into())], updates: ("13 Updates on 2 Servers".into(), String::new(), true), old_shares: Default::default(), weekly: &Weekly::default(), hosts: &hosts, nas: &[], history: &super::super::history::demo(1_800_000_000), limit: 80 });
        assert_eq!((s.state, s.state_text.as_str()), (BAD, "1 problem, 1 to look at"));
        let l = line(&s, "item app web x");
        assert_eq!((l.sub.as_str(), l.action.as_str(), l.opens), ("It ended", "Restart", true));
        assert_eq!(line(&s, "updates").action, "Update All");
        assert_eq!(line(&s, "head What Crawlspace Did").action, "Show All");
        assert_eq!(l.other, "Dismiss");
        let s = overview(&Overview { running: vec![], items: &[], dismissed: &[(item, 0)], busy: &[], windows: &[], certificates: &[], updates: Default::default(), old_shares: Default::default(), weekly: &Weekly::default(), hosts: &hosts, nas: &[], history: &Default::default(), limit: 80 });
        assert_eq!((s.state, s.state_text.as_str(), line(&s, "well").title.as_str()), (GOOD, "Nothing new", "Nothing New"));
        assert_eq!((line(&s, "dismissed").sub.as_str(), line(&s, "dismissed").opens), ("x on web Has Stopped", true));
        assert_eq!((of(41 << 30, 64 << 30), looks(0, 0)), ("41 of 64 GB".into(), "All is well".into()));
    }

    #[test]
    fn a_host_has_its_machines_and_its_updates() {
        let mut h = super::super::machines::demo().remove(0);
        h.reading.nodes[0].updates = 4;
        let page = |h: &Host| host(&OneHost { host: h, node: &h.reading.nodes[0], can_ssh: true, limit: 80 });
        let s = page(&h);
        assert_eq!((s.title.as_str(), s.state_text.as_str(), line(&s, "proxmox").other.as_str()), ("Attic", "4 updates", "Open SSH"));
        assert_eq!(line(&s, "proxmox").sub, "pve1.home.arpa, on for 31 days");
        assert_eq!(line(&s, "machine attic/103").state_text, "Off");
        assert_eq!(line(&s, "head Machines").action, "Add");
        h.reading.nodes[0].online = false;
        let s = page(&h);
        assert!(line(&s, "proxmox").bad && line(&s, "proxmox").other.is_empty() && line(&s, "head Machines").action.is_empty());
    }

    #[test]
    fn the_settings_say_how_they_are() {
        let hosts = super::super::machines::demo();
        let set = Set { hosts: &hosts, nas: (2, 2), unifi: Some(Some(true)), version: "1.0.0", ..Default::default() };
        let s = settings(&set);
        assert_eq!((line(&s, "page 2").sub.as_str(), line(&s, "page 2").state_text.as_str()), ("2 Proxmox hosts, 2 TrueNAS and UniFi", "All connected"));
        assert_eq!(line(&s, "page 15").sub, "All on. Low space from 80%");
        let s = settings(&Set { nas: (2, 1), warn: Warn { space: false, apps: false, ..Default::default() }, ..set });
        assert_eq!((line(&s, "page 2").state_text.as_str(), line(&s, "page 15").sub.as_str()), ("1 not connected", "4 of 6 on"));
    }

    #[test]
    fn a_web_page_is_found() {
        let a = |ports: &[u16]| App { kind: AppKind::Container, id: "x".into(), about: String::new(), state: AppState::On, boot: true, why: String::new(), group: String::new(), vanishes: false, sick: false, ports: ports.to_vec() };
        assert_eq!(web("h", &a(&[5432])), None);
        assert_eq!(web("h", &a(&[443, 8080])).as_deref(), Some("http://h:8080"));
        assert_eq!(web("h", &a(&[443])).as_deref(), Some("https://h"));
    }
}
