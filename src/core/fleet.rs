//! The pages of what runs: the machines, one machine with its tabs, the apps of all servers, and the
//! updates. Only data, so that the tests and the demo see the same as the user.

use super::apps::{App, Kind, State as AppState};
use super::hardware::{Certificates, Snapshot};
use super::health::since;
use super::machines::{size, used, Host, Link, Machine, Node, Progress};
use super::pages::{app_key, count, meter, of, open_end, processor};
use super::create::Setup;
use super::sheet::{day, ic, section, tab, upper, when, Line, Meter, Tab, BAD, GOOD, IDLE, LOOK};
use super::ssh::KeyState;
use super::table::{bar, btn, buttons, cell, col, dim, plain, row, state, switch, Btn, Cell, Col, List, Row, View};
use super::ubuntu::{MountState, Report};
use super::watch::{Item, Space};
use super::work::Progress as Doing;
use crate::net::hardware::Look;
use std::collections::BTreeMap;

/// What is known of a machine besides what Proxmox says.
#[derive(Debug, Clone, Default)]
pub struct Known {
    /// SSH or Remote Desktop can be opened.
    pub ssh: bool,
    pub desktop: bool,
    pub key: Option<KeyState>,
    /// Ubuntu, so Crawlspace can look after it.
    pub ubuntu: bool,
    /// Such as "Ubuntu 24.04.3 LTS", once the server itself said it.
    pub system: String,
    /// What is done with it now, in words.
    pub busy: Option<String>,
    /// It did not answer, or the last job on it failed.
    pub problem: String,
    pub updates: u32,
    pub restart: bool,
    /// Its first disk.
    pub disk: Option<Space>,
}

/// A server that is not on Proxmox.
pub struct Own {
    pub name: String,
    pub address: String,
}

/// By "whole/number", or "own/number" for a server of the user's own list.
pub type All<'a> = &'a dyn Fn(&str) -> Known;

const MACHINE_COLS: [Col; 7] = [col("Name", 0), col("System", 118).wide(), col("Processor", 64).wide(), col("Memory", 88), col("Disk", 98).wide(), col("State", 92), col("", 98).right()];

pub const MACHINES: &str = "machines";
pub const APPS: &str = "apps";
pub const UPDATES: &str = "updates";

/// "Ubuntu 24.04" of "Ubuntu 24.04.3 LTS": for a narrow column.
pub fn short_system(s: &str) -> String {
    let mut w = s.split_whitespace();
    match (w.next(), w.next()) {
        (Some("Ubuntu"), Some(v)) => format!("Ubuntu {}", v.splitn(3, '.').take(2).collect::<Vec<_>>().join(".")),
        (Some("Microsoft"), Some(_)) => s.trim_start_matches("Microsoft ").into(),
        _ => s.into(),
    }
}

/// "4.1 of 16 GB" with its bar, or nothing.
fn amount(now: u64, all: u64, limit: u32) -> Cell {
    if all == 0 {
        return dim("").by(-1.0);
    }
    let part = now as f64 / all as f64;
    Cell { dim: true, ..bar(of(now, all), part as f32, part * 100.0 >= limit as f64) }
}

fn percent(n: f64) -> Cell {
    dim(format!("{:.0}%", n * 100.0)).by(n)
}

/// A long step has no room in a list.
fn short_step(s: &str) -> String {
    if s.chars().count() > 16 { format!("{}…", s.split(' ').next().unwrap_or_default()) } else { s.into() }
}

/// The dot and the word for a machine: the worst that is known of it.
fn word(h: Option<&Host>, m: Option<&Machine>, k: &Known, limit: u32) -> (i32, String) {
    let base = h.zip(m).map(|(h, m)| (h.state(m), h.note(m.vmid)));
    if let Some(((d, t), Some(Progress::Busy(_) | Progress::Failed(_)))) = base {
        return (d as i32, t.into());
    }
    if let Some(s) = &k.busy {
        return (LOOK, short_step(s));
    }
    let on = base.is_none_or(|((d, _), _)| d as i32 == GOOD);
    match base {
        Some(((d, t), _)) if !on => (d as i32, t.into()),
        _ if !k.problem.is_empty() => (BAD, "Problem".into()),
        _ => match k.disk.as_ref().map(Space::percent).filter(|p| *p >= limit) {
            Some(p) => (BAD, format!("Disk {p}%")),
            None if k.restart => (LOOK, "Needs restart".into()),
            None if base.is_none() && k.system.is_empty() => (IDLE, "Not checked".into()),
            None => (GOOD, "Running".into()),
        },
    }
}

fn opener(k: &Known) -> Option<Btn> {
    match k.key {
        Some(KeyState::NotThere) if k.ssh => Some(btn("Put Key")),
        Some(KeyState::SudoAsks) if k.ssh => Some(btn("Set Up Sudo")),
        _ if k.ssh => Some(btn("Open SSH")),
        _ if k.desktop => Some(btn("Open Desktop")),
        _ => None,
    }
}

/// `bulk`: what can be done with the picked ones.
pub fn machines(hosts: &[&Host], own: &[Own], known: All, limit: u32, bulk: Vec<Btn>, v: &mut View) -> Vec<Line> {
    let (mut heads, mut rows) = (vec![], vec![]);
    let none = || dim("");
    let mut add = |heading: &str, h: &Host, m: &Machine| {
        let key = format!("{}/{}", h.whole(), m.vmid);
        let k = known(&key);
        let (dot, text) = word(Some(h), Some(m), &k, limit);
        let (cpu, memory) = match m.used.filter(|_| m.running) {
            Some((c, used)) => (percent(c), amount(used, m.memory, 101)),
            None => (none().by(-1.0), none().by(-1.0)),
        };
        let disk = k.disk.as_ref().filter(|_| m.running).map_or(none().by(-1.0), |d| amount(d.used, d.total, limit));
        let system = if k.system.is_empty() { m.guest.system.clone().unwrap_or_default() } else { k.system.clone() };
        let act = if m.running { opener(&k) } else { Some(btn("Start").off(!h.usable(m))) };
        let mut r = row(format!("machine {key}"), &m.name, vec![cell(&m.name).icon(if m.container { ic::BOX } else { ic::DESKTOP }), dim(short_system(&system)), cpu, memory, disk, state(dot, text), buttons(act)])
            .opens()
            .picks(h.usable(m))
            .below(heading)
            .chip("Problems", dot == BAD)
            .chip("Updates", k.updates > 0)
            .chip("Off", !m.running);
        r.words = format!("{} {}", m.vmid, m.address().unwrap_or_default());
        rows.push(r);
    };
    for h in hosts {
        let several = h.reading.nodes.len() > 1;
        let lost = match h.link {
            Link::Connecting => Some((LOOK, "Connecting…")),
            Link::Failed(_) => Some((BAD, "Not connected")),
            Link::Connected => None,
        };
        let head = |key: &str, name: &str, n: Option<&Node>| {
            let n = n.filter(|n| n.online && lost.is_none());
            let (dot, text) = lost.unwrap_or(if n.is_none() { (BAD, "No answer") } else if h.reading.no_majority { (BAD, "No majority") } else { (GOOD, "Online") });
            let used = n.map(|n| n.stores.iter().fold((0, 0), |(u, t), s| (u + s.used, t + s.total))).unwrap_or_default();
            let mut r = row(key, name, vec![cell(name).icon(ic::SERVER).bold(), dim(if h.reading.version.is_empty() { String::new() } else { format!("Proxmox {}", h.reading.version) }), n.map_or(none(), |n| percent(n.cpu)), n.map_or(none(), |n| amount(n.memory_used, n.memory, 95)), amount(used.0, used.1, limit), state(dot, text), buttons(n.filter(|n| h.ssh_name(&n.name).is_some()).map(|_| btn("Open SSH")))]);
            r.opens = !key.ends_with('/');
            r
        };
        if h.reading.nodes.is_empty() {
            let key = format!("host {}/", h.id);
            heads.push(head(&key, &h.name, None));
            h.reading.machines.iter().for_each(|m| add(&key, h, m));
        }
        for n in &h.reading.nodes {
            let key = format!("host {}/{}", h.id, n.name);
            heads.push(head(&key, if several { &n.name } else { &h.name }, Some(n)));
            h.reading.machines.iter().filter(|m| !several || m.node == n.name).for_each(|m| add(&key, h, m));
        }
    }
    if !own.is_empty() {
        heads.push(row("own", "Not on Proxmox", vec![cell("Not on Proxmox").icon(ic::GLOBE).bold(), none(), none(), none(), none(), none(), Cell::default()]));
    }
    for (i, s) in own.iter().enumerate() {
        let k = known(&format!("own/{i}"));
        let (dot, text) = word(None, None, &k, limit);
        let disk = k.disk.as_ref().map_or(none().by(-1.0), |d| amount(d.used, d.total, limit));
        let mut r = row(format!("machine own/{i}"), &s.name, vec![cell(&s.name).icon(ic::SERVER), dim(short_system(&k.system)), none().by(-1.0), none().by(-1.0), disk, state(dot, text), buttons(opener(&k))]).opens().picks(true).below("own").chip("Problems", dot == BAD).chip("Updates", k.updates > 0);
        r.words = s.address.clone();
        rows.push(r);
    }
    List {
        key: MACHINES,
        cols: MACHINE_COLS.to_vec(),
        chips: vec![("Problems", Some(BAD)), ("Updates", Some(LOOK)), ("Off", Some(IDLE))],
        group: "Host",
        heads,
        rows,
        bulk,
        empty: ("No Server Yet".into(), "Connect a Proxmox host under Settings, and its machines appear here".into()),
        ..Default::default()
    }
    .lines(v)
}

// ---------------------------------------------------------------- one machine

pub const SUMMARY: &str = "Summary";
pub const ITS_APPS: &str = "Apps";
pub const MOUNTS: &str = "Mounted Shares";
pub const ITS_UPDATES: &str = "Updates";
pub const KEPT: &str = "Snapshots and Backup";
pub const HARDWARE: &str = "Hardware";
pub const MANAGE: &str = "Manage";

pub struct One<'a> {
    /// None: it is not on Proxmox.
    pub on: Option<(&'a Host, &'a Machine)>,
    /// The name of its host for the user.
    pub node: &'a str,
    pub name: &'a str,
    /// Its name in DNS, or its address.
    pub address: &'a str,
    pub known: Known,
    pub report: Option<&'a Report>,
    pub look: Option<&'a Look>,
    /// What is wrong with it.
    pub items: &'a [Item],
    /// When its updates install by themselves, or "".
    pub weekly: String,
    pub limit: u32,
    /// Something else is done with it now, in words.
    pub working: Option<&'a str>,
}

impl One<'_> {
    pub fn state(&self) -> (i32, String) {
        word(self.on.map(|o| o.0), self.on.map(|o| o.1), &self.known, self.limit)
    }

    /// The parts of its page. What it does not have is not there.
    pub fn tabs(&self) -> Vec<Tab> {
        let mut all = vec![tab(SUMMARY, 0, None)];
        if self.known.ubuntu {
            if let Some(apps) = self.report.and_then(|r| r.apps.as_ref()) {
                let bad = apps.iter().filter(|a| app_state(a).0 == BAD).count();
                all.push(tab(ITS_APPS, if bad > 0 { bad } else { apps.len() }, (bad > 0).then_some(BAD)));
            }
            if let Some(r) = self.report {
                let bad = r.mounts.iter().filter(|m| m.state != MountState::Mounted && !m.by_hand).count();
                all.push(tab(MOUNTS, if bad > 0 { bad } else { r.mounts.len() }, (bad > 0).then_some(BAD)));
            }
            all.push(tab(ITS_UPDATES, self.known.updates as usize, (self.known.updates > 0).then_some(LOOK)));
        }
        if self.on.is_some_and(|(_, m)| !m.container) {
            all.push(tab(KEPT, 0, None));
            all.push(tab(HARDWARE, 0, self.look.is_some_and(|l| l.hardware.certificates == Certificates::Old).then_some(LOOK)));
        }
        all.push(tab(MANAGE, 0, None));
        all
    }

    /// The buttons at the top.
    pub fn buttons(&self) -> Vec<Btn> {
        let mut all: Vec<Btn> = vec![];
        let on = self.on.is_none_or(|(_, m)| m.running);
        if on {
            all.extend(opener(&self.known).map(Btn::first));
        }
        match self.on {
            Some((h, m)) => {
                let off = !h.usable(m) || self.working.is_some();
                all.push(btn("Console"));
                if m.running {
                    all.push(btn("Restart").ask(format!("Restart {}?", m.name), "Restart").off(off));
                    all.push(btn("Shut Down").ask(format!("Shut {} down?", m.name), "Shut Down").off(off));
                } else {
                    all.push(btn("Start").first().off(off));
                }
            }
            None if self.known.ubuntu && self.report.is_some() => all.push(btn("Restart").ask(format!("Restart {}?", self.name), "Restart").off(self.known.busy.is_some())),
            None => {}
        }
        all
    }
}

const PAIRS: [Col; 3] = [col("", 130), col("", 0), col("", 200).right()];

fn pair(key: &str, name: &str, value: impl Into<String>, acts: impl IntoIterator<Item = Btn>) -> Row {
    row(key, name, vec![dim(name), cell(value), buttons(acts)])
}

fn pairs(key: &'static str, rows: Vec<Row>) -> Line {
    let mut l = plain(key, PAIRS.to_vec(), rows);
    if let Some(t) = &mut l.table {
        t.wraps = true;
    }
    l
}

fn updates_text(r: &Report) -> String {
    match r.updates {
        None => "They could not be read".into(),
        Some(0) if r.restart => "None, but it needs a restart".into(),
        Some(0) => "None".into(),
        Some(n) if r.security > 0 => format!("{n}, {} for security", r.security),
        Some(n) => n.to_string(),
    }
}

pub fn taken(l: &Look) -> String {
    l.snapshots.first().map_or("None".into(), |s: &Snapshot| format!("{}, {}", upper(&when(s.at)), s.title()))
}

pub fn backed_up(l: &Look) -> String {
    match (&l.nightly, l.backups.first()) {
        (_, Some(b)) => format!("{} to {}, {}", upper(&when(b.at)), b.id.split(':').next().unwrap_or_default(), size(b.size)),
        (Some((_, at)), None) => format!("The first one comes at {at}"),
        (None, None) if l.backup_stores.is_empty() => "Proxmox has no storage for backups".into(),
        (None, None) => "None".into(),
    }
}

pub fn summary(o: &One) -> Vec<Line> {
    let mut l = vec![];
    let busy = o.working.is_some() || o.known.busy.is_some();
    let disk = o.known.disk.as_ref().filter(|d| d.total > 0).map(|d| meter("Disk", d.used, d.total, o.limit));
    let live: Vec<Meter> = match o.on {
        Some((_, m)) => m.used.filter(|_| m.running).into_iter().flat_map(|(c, mem)| [processor(c, Some(m.cpus)), meter("Memory", mem, m.memory, 101)]).chain(disk.filter(|_| m.running)).collect(),
        None => disk.into_iter().collect(),
    };
    if !live.is_empty() {
        l.push(Line::meters("live", ic::PULSE, "", live));
        l.push(Line::gap("below live"));
    }
    let mut r = vec![];
    if let Some(w) = o.working.or(o.known.busy.as_deref()) {
        r.push(pair("working", "Now", w, None));
    }
    for i in o.items {
        let text = if i.text.is_empty() { i.title.clone() } else { format!("{}. {}", i.title, open_end(&i.text)) };
        let mut p = pair(&format!("item {}", i.key), "Problem", text, (!i.action.is_empty()).then(|| btn(i.action).off(busy)).into_iter().chain([btn("Dismiss")]));
        p.cells[1].bad = true;
        r.push(p);
    }
    if !o.known.problem.is_empty() {
        let mut p = pair("problem", "Problem", open_end(&o.known.problem), o.known.ubuntu.then(|| btn("Check Now").off(busy)));
        p.cells[1].bad = true;
        r.push(p);
    }
    match o.known.key {
        Some(KeyState::NotThere) => r.push(pair("key", "SSH Key", "The key of this PC is not on it yet. Without it, Crawlspace can’t look after this server", [btn("Put Key")])),
        Some(KeyState::SudoAsks) => r.push(pair("key", "SSH Key", "It works, but sudo asks for a password, so Crawlspace can’t look after this server", [btn("Set Up Sudo")])),
        _ => {}
    }
    let system = if o.known.system.is_empty() { o.on.and_then(|(_, m)| m.guest.system.clone()).unwrap_or("Not known".into()) } else { o.known.system.clone() };
    let up = o.on.filter(|(_, m)| m.running && m.uptime > 0).map(|(_, m)| format!(", on for {}", since(m.uptime))).unwrap_or_default();
    r.push(pair("system", "System", format!("{system}{up}"), None));
    if let Some(rep) = o.report.filter(|_| o.known.ubuntu) {
        let some = rep.updates > Some(0);
        let text = updates_text(rep);
        let act = if some { Some(btn("Update Now").off(busy)) } else if rep.restart { Some(btn("Restart").ask(format!("Restart {}?", o.name), "Restart").off(busy)) } else { None };
        r.push(pair("updates", "Updates", if some && !o.weekly.is_empty() { format!("{text}. They install on {}", o.weekly) } else { text }, act));
    }
    r.push(pair("address", "Address", if o.address.is_empty() { "Not known" } else { o.address }, (!o.address.is_empty()).then(|| btn("Copy"))));
    if let Some((_, m)) = o.on {
        r.push(pair("host", "Host", format!("{}, {} {}", o.node, if m.container { "container" } else { "VM" }, m.vmid), (o.look.is_some_and(|l| !l.hosts.is_empty())).then(|| btn("Move").off(busy))));
    }
    if let Some(look) = o.look {
        r.push(pair("snapshot", "Last Snapshot", taken(look), [btn("Take Snapshot").off(busy)]));
        r.push(pair("backup", "Last Backup", backed_up(look), (!look.backup_stores.is_empty()).then(|| btn("Back Up Now").off(busy))));
    }
    l.push(pairs("summary", r));
    l
}

/// The dot and the word for an app.
pub fn app_state(a: &App) -> (i32, String) {
    let dot = match a.state {
        AppState::On if !a.sick => GOOD,
        AppState::Failed | AppState::On | AppState::Lost => BAD,
        AppState::Busy => LOOK,
        _ => IDLE,
    };
    (dot, a.state_text().into())
}

pub fn kind_text(a: &App) -> &'static str {
    if a.kind == Kind::Container { "Container" } else { "Service" }
}

/// An app in a list.
pub struct Seen<'a> {
    pub app: &'a App,
    /// Where it runs: user@host, and the name of the server.
    pub at: &'a str,
    pub on: &'a str,
    /// What is done with it now.
    pub now: Option<&'a str>,
    /// It can be started and stopped now.
    pub ready: bool,
    /// The server gives no answer.
    pub silent: bool,
    pub web: bool,
    /// There is a newer image.
    pub newer: bool,
}

/// For a server with several apps, its key is that of pages::app_key behind user@host.
pub fn seen_key(at: &str, a: &App) -> String {
    format!("{}@@{at}", app_key(a))
}

fn app_row(s: &Seen, all: bool) -> Row {
    let a = s.app;
    let (dot, text) = match s.now {
        Some(n) => (LOOK, n.to_string()),
        None if s.silent => (IDLE, "No answer".into()),
        None if s.newer && app_state(a).0 == GOOD => (LOOK, "Update available".into()),
        None => app_state(a),
    };
    let mut acts = vec![];
    if s.web && a.state == AppState::On {
        acts.push(btn("Open"));
    } else if dot == BAD && a.state != AppState::Lost {
        acts.push(btn("Log"));
    }
    acts.extend(a.powers().iter().map(|p| btn(p.word()).off(!s.ready)));
    let mut cells = vec![cell(a.name()).icon(if a.kind == Kind::Container { ic::BOX } else { ic::APPS })];
    if all {
        cells.push(dim(s.on));
    }
    cells.extend([dim(kind_text(a)), state(dot, text), buttons(acts)]);
    let mut r = row(seen_key(s.at, a), if all { format!("{} on {}", a.name(), s.on) } else { a.name().to_string() }, cells)
        .opens()
        .picks(all && a.powers().iter().any(|p| p.word() != "Install"))
        .below(format!("server {}", s.at))
        .chip("Problems", dot == BAD)
        .chip("Updates", s.newer)
        .chip("Off", matches!(a.state, AppState::Off | AppState::Paused));
    r.words = format!("{} {}", a.about, a.group);
    r
}

/// A server that did not say yet which apps it has: its key, its name, why, and whether that is a problem.
pub type Away = (String, String, String, bool);

pub fn apps(all: &[Seen], away: &[Away], bulk: Vec<Btn>, v: &mut View) -> Vec<Line> {
    let mut heads: BTreeMap<(String, &str), Row> = BTreeMap::new();
    for s in all {
        heads.entry((s.on.to_lowercase(), s.at)).or_insert_with(|| row(format!("server {}", s.at), s.on, vec![cell(s.on).icon(ic::SERVER).bold(), Cell::default(), Cell::default(), Cell::default(), Cell::default()]));
    }
    let mut l = List {
        key: APPS,
        cols: vec![col("App", 0), col("Machine", 120), col("Kind", 76).wide(), col("State", 130), col("", 204).right()],
        chips: vec![("Problems", Some(BAD)), ("Updates", Some(LOOK)), ("Off", Some(IDLE))],
        group: "Machine",
        heads: heads.into_values().collect(),
        rows: all.iter().map(|s| app_row(s, true)).collect(),
        bulk,
        empty: ("No Apps Yet".into(), "Programs that you installed on your Ubuntu servers and their Docker containers appear here by themselves".into()),
        ..Default::default()
    }
    .lines(v);
    if !away.is_empty() {
        section(&mut l, "Servers Without an Answer", "");
        l.push(plain("away", vec![col("", 200), col("", 0)], away.iter().map(|(key, name, why, bad)| row(format!("machine {key}"), name, vec![cell(name).icon(ic::SERVER), Cell { bad: *bad, ..dim(why) }]).opens()).collect()));
    }
    l
}

pub fn its_apps(all: &[Seen]) -> Vec<Line> {
    if all.is_empty() {
        return vec![Line::row("no apps", ic::APPS, "No Apps Yet", "Installed programs and Docker containers appear here by themselves")];
    }
    vec![plain("apps", vec![col("App", 0), col("Kind", 90), col("State", 140), col("", 204).right()], all.iter().map(|s| app_row(s, false)).collect())]
}

/// `had`: the shares that it had before, with what happened to them.
pub fn mounts(r: &Report, had: &[(String, String, String)], busy: bool, stuck: bool) -> Vec<Line> {
    let text = |t: &str| t.replace(r"\040", " ");
    let mut l = vec![Line::heading("head mounts", "", "")];
    l[0].buttons = vec![btn("Show fstab"), btn("Mount a Share").off(busy)];
    if r.mounts.is_empty() {
        l.push(Line::row("no mounts", ic::SHARE, "No Mounted Shares", ""));
    } else {
        let rows = r.mounts.iter().map(|m| {
            let (dot, word) = match m.state {
                MountState::Mounted => (GOOD, "Mounted"),
                MountState::NotMounted => (BAD, "Not mounted"),
                MountState::NoAnswer => (BAD, "No answer"),
            };
            let first = (m.state == MountState::NotMounted).then(|| btn("Mount").off(busy));
            let force = (m.state == MountState::NoAnswer && stuck).then(|| btn("Force").ask(format!("Take {} off by force? What is not written yet is lost", text(&m.target)), "Force").off(busy));
            let gone = btn("Remove").ask(format!("Take {} off this server? The files stay on the NAS", text(&m.target)), "Remove").off(busy);
            row(
                format!("mount {}", m.target),
                text(&m.target),
                vec![cell(text(&m.target)).icon(ic::SHARE), dim(text(&m.source)), dim(format!("{}, {}", if m.kind == "cifs" { "SMB" } else { "NFS" }, if m.read_only { "read only" } else { "read and change" })).by(m.read_only as u8 as f64), state(dot, word), buttons(first.into_iter().chain(force).chain([btn("Change").off(busy), gone]))],
            )
        });
        l.push(plain("mounts", vec![col("Folder", 120), col("From", 0), col("Access", 142).wide(), col("State", 92), col("", 206).right()], rows.collect()));
    }
    if !had.is_empty() {
        section(&mut l, "Mounted Before", "");
        l.push(plain("had", vec![col("Folder", 150), col("From", 0), col("", 190).right()], had.iter().map(|(at, from, why)| row(format!("had {at}"), text(at), vec![cell(text(at)).icon(ic::SHARE), dim(if why.is_empty() { from.clone() } else { format!("{from}. {why}") }), buttons([btn("Mount Again").off(busy), btn("Forget")])])).collect()));
    }
    l
}

pub struct Updating<'a> {
    pub report: Option<&'a Report>,
    pub setup: &'a Setup,
    pub name: &'a str,
    /// On Proxmox, so a snapshot can be taken; and whether it is.
    pub snapshot: Option<bool>,
    /// It takes part in the weekly updates, if those are on.
    pub weekly: Option<(bool, String)>,
    pub doing: Option<&'a Doing>,
    pub busy: Option<&'a str>,
    pub checked: String,
}

pub fn its_updates(u: &Updating) -> Vec<Line> {
    let busy = u.busy.is_some();
    let mut l = vec![];
    let mut rows = vec![];
    if let Some(b) = u.busy {
        rows.push(pair("working", "Now", u.doing.map_or(b.to_string(), |d| d.step.clone()), None));
    }
    let Some(r) = u.report else {
        if rows.is_empty() {
            rows.push(pair("check", "Updates", "Not checked yet", [btn("Check Now")]));
        }
        return vec![pairs("updates", rows)];
    };
    let main = if r.updates > Some(0) { Some(btn("Update Now").first().off(busy)) } else if r.restart { Some(btn("Restart").first().ask(format!("Restart {}?", u.name), "Restart").off(busy)) } else { None };
    rows.push(pair("updates", "Updates", updates_text(r), [btn("Check Now").off(busy)].into_iter().chain(main)));
    rows.push(pair("checked", "Last Checked", if r.stale { format!("{}. The package lists could not be fetched, so there may be more", upper(&u.checked)) } else { upper(&u.checked) }, None));
    if let Some((on, at)) = &u.weekly {
        let mut w = pair("each week", "Each Week", at.as_str(), None);
        w.cells[2] = Cell { switch: Some(*on), ..Default::default() };
        rows.push(w);
    }
    if !r.next.is_empty() {
        rows.push(pair("upgrade", "Upgrade", format!("Ubuntu {} is available", r.next), [btn("Upgrade").ask(format!("Upgrade {} to Ubuntu {}? {}", u.name, r.next, r.about_next(u.snapshot)), "Upgrade").off(busy)]));
    }
    l.push(pairs("updates", rows));
    if let Some(d) = u.doing.filter(|d| !d.lines.is_empty()) {
        l.push(Line::gap("above log"));
        l.push(Line::log("log", &d.lines));
    }
    if !r.from.is_empty() {
        section(&mut l, "Other Package Sources", "");
        l.push(plain(
            "sources",
            vec![col("Source", 220), col("", 0), col("State", 100), col("", 90).right()],
            r.from
                .iter()
                .map(|f| {
                    let dead = r.dead.contains(&f.site);
                    let (dot, word, about) = match (f.on, f.by_upgrade) {
                        (true, _) if dead => (BAD, "No answer", ""),
                        (true, _) => (GOOD, "On", ""),
                        (false, true) => (LOOK, "Off", "Turned off by the upgrade. Each check tries again"),
                        (false, false) => (IDLE, "Off", ""),
                    };
                    row(format!("source {}", f.id), &f.site, vec![cell(&f.site).icon(ic::DOWNLOAD), dim([f.suites.as_str(), about].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ")), state(dot, word), buttons((!f.on).then(|| btn("Turn On").off(busy)))])
                })
                .collect(),
        ));
    }
    let other = r.differences(u.setup);
    if !other.is_empty() {
        section(&mut l, "Differs from Your Other Servers", "");
        l.push(plain("differences", vec![col("", 220), col("", 0), col("", 90).right()], other.iter().enumerate().map(|(i, d)| row(format!("difference {i}"), d.title(), vec![cell(d.title()), dim(d.change(u.setup)), buttons([btn("Apply").off(busy)])])).collect()));
    }
    if let Some(w) = r.last.as_ref().filter(|w| w.end > 0) {
        section(&mut l, w.title(), &w.about(&when(w.end)));
        if !w.kept.is_empty() {
            l.push(Line::hint("kept", format!("Held back: {}", w.kept.join(", "))));
        }
        let text = [w.packages(), w.log.clone()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
        if !text.is_empty() {
            l.push(Line::log("last log", text));
        }
    }
    l
}

/// `deleting`: what goes, and the name to type, once the user asked for it.
pub fn manage(o: &One, network: &str, deleting: Option<(&str, &str)>) -> Vec<Line> {
    let busy = o.working.is_some() || o.known.busy.is_some();
    let mut l = vec![];
    let mut r = vec![];
    match o.on {
        Some((h, m)) => {
            let usable = h.usable(m) && !busy;
            r.push(pair("network", "DNS and Address", network, [btn("Change")]));
            if !m.container {
                r.push(pair("number", "VM Number", m.vmid.to_string(), [btn("Change").off(o.look.is_none() || busy)]));
                if o.look.is_some_and(|l| !l.hosts.is_empty()) {
                    r.push(pair("host", "Host", o.node, [btn("Move").off(busy)]));
                }
            }
            if m.running {
                r.push(pair("force", "Force Stop", "As if its power was cut. Work that is not saved is lost", [btn("Force Stop").ask(format!("Force {} to stop? Work that is not saved is lost", m.name), "Force Stop").off(!usable)]));
            }
            if !m.container {
                r.push(pair("delete", "Delete", if m.running { "With its disks. Shut it down first" } else { "With its disks" }, [btn("Delete").off(!usable || m.running)]));
            }
        }
        None => r.push(pair("forget", "Remove", "Only from Crawlspace. The server stays as it is", [btn("Remove").ask(format!("Remove {} from Crawlspace?", o.name), "Remove")])),
    }
    l.push(pairs("manage", r));
    if let Some((text, name)) = deleting {
        l.push(Line::gap("above delete"));
        l.push(Line::confirm("delete now", format!("Delete {}?", o.name), text, name));
    }
    l
}

// ---------------------------------------------------------------- the updates of everything

/// One thing that gets updates.
pub struct Update {
    /// "machine …", "node …" or that of an app.
    pub key: String,
    pub icon: &'static str,
    pub name: String,
    pub system: String,
    /// None: not checked.
    pub updates: Option<u32>,
    pub security: u32,
    pub restart: bool,
    /// For a container: there is a newer image.
    pub newer: bool,
    /// In seconds.
    pub last: i64,
    /// It takes part each week. None: it can't.
    pub weekly: Option<bool>,
    pub busy: Option<String>,
    pub problem: bool,
}

/// A step to a newer release: its key, what it is, and for which machines: their keys and names.
pub struct Upgrade {
    pub key: String,
    pub icon: &'static str,
    pub title: String,
    pub names: Vec<String>,
    pub button: &'static str,
    pub question: String,
    pub busy: bool,
}

pub fn updates(all: &[Update], upgrades: &[Upgrade], bulk: Vec<Btn>, v: &mut View) -> Vec<Line> {
    let weekly = all.iter().any(|u| u.weekly.is_some());
    let rows = all.iter().map(|u| {
        let n = u.updates.unwrap_or(0);
        let (dot, text) = match &u.busy {
            Some(b) => (LOOK, short_step(b)),
            None if u.problem => (BAD, "Failed".into()),
            None if u.newer => (LOOK, "New version".into()),
            None => match u.updates {
                None => (IDLE, "Not checked".into()),
                Some(0) if u.restart => (LOOK, "Needs restart".into()),
                Some(0) => (GOOD, "None".to_string()),
                Some(n) if u.security > 0 => (LOOK, format!("{n}, {} security", u.security)),
                Some(n) => (LOOK, n.to_string()),
            },
        };
        let act = if n > 0 || u.newer { Some("Update") } else if u.restart && u.key.starts_with("machine ") { Some("Restart") } else { None };
        let act = act.map(|t| if t == "Restart" { btn(t).ask(format!("Restart {}?", u.name), t) } else { btn(t) }.off(u.busy.is_some()));
        row(&u.key, &u.name, vec![cell(&u.name).icon(u.icon), dim(short_system(&u.system)), state(dot, text).by(-(n as f64) - u.newer as u8 as f64 * 0.5), dim(if u.last > 0 { day(u.last) } else { String::new() }).by(-u.last as f64), u.weekly.map_or(Cell::default(), switch), buttons(act)])
            .opens()
            .picks(act_is(&u.busy, n, u.newer))
            .chip("With Updates", n > 0 || u.newer)
            .chip("Problems", dot == BAD)
    });
    let mut l = List {
        key: UPDATES,
        cols: vec![col("Name", 0), col("System", 150).wide(), col("Updates", 124), col("Last Updated", 100).wide(), if weekly { col("Each Week", 72) } else { col("", 1) }, col("", 90).right()],
        chips: vec![("With Updates", Some(LOOK)), ("Problems", Some(BAD))],
        rows: rows.collect(),
        bulk,
        empty: ("Nothing to Update Yet".into(), "Ubuntu servers, Proxmox hosts and Docker containers appear here".into()),
        ..Default::default()
    }
    .lines(v);
    if !upgrades.is_empty() {
        section(&mut l, "Upgrades", "");
        l.push(plain("upgrades", vec![col("", 300), col("", 0), col("", 110).right()], upgrades.iter().map(|u| row(&u.key, &u.title, vec![cell(&u.title).icon(u.icon), dim(u.names.join(", ")), buttons([btn(u.button).ask(&u.question, u.button).off(u.busy)])])).collect()));
    }
    l
}

fn act_is(busy: &Option<String>, n: u32, newer: bool) -> bool {
    busy.is_none() && (n > 0 || newer)
}

/// What the line of a host says: "5 machines, 4 running".
pub fn on_it(h: &Host, node: &str) -> String {
    let all: Vec<&Machine> = h.reading.machines.iter().filter(|m| h.reading.nodes.len() < 2 || m.node == node).collect();
    format!("{}, {} running", count(all.len(), "machine", "machines"), all.iter().filter(|m| m.running).count())
}

/// How much of its memory, in short words.
pub fn memory_text(n: &Node) -> String {
    format!("{} of {}", used(n.memory_used, n.memory), size(n.memory))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::machines;

    fn known(key: &str) -> Known {
        let ubuntu = key.starts_with("own") || ["101", "103", "104"].iter().any(|n| key.ends_with(n));
        Known { ssh: ubuntu, ubuntu, system: if ubuntu { "Ubuntu 24.04.3 LTS".into() } else { String::new() }, updates: key.ends_with("101") as u32 * 3, disk: key.ends_with("101").then(|| Space { name: "/".into(), used: 90, total: 100 }), ..Default::default() }
    }

    fn table(l: &[Line]) -> &super::super::table::Table {
        l.iter().find_map(|l| l.table.as_deref()).expect("a table")
    }

    #[test]
    fn machines_are_below_their_hosts() {
        let hosts = machines::demo();
        let all: Vec<&Host> = hosts.iter().collect();
        let own = [Own { name: "pi".into(), address: "pi.lan".into() }];
        let mut v = View::default();
        let l = machines(&all, &own, &known, 80, vec![], &mut v);
        let t = table(&l);
        assert!(t.rows[0].head && t.rows[0].opens && t.rows[0].cells[0].text == "Attic", "{:?}", t.rows[0]);
        let pi = t.rows.last().unwrap();
        assert_eq!((pi.key.as_str(), pi.cells[1].text.as_str(), pi.cells[5].text.as_str()), ("machine own/0", "Ubuntu 24.04", "Running"));
        let full = t.rows.iter().find(|r| r.key.ends_with("/101") && !r.head).unwrap();
        assert_eq!((full.cells[5].dot, full.cells[5].text.as_str()), (Some(BAD), "Disk 90%"));
        assert!(t.rows.iter().filter(|r| r.chips.contains(&"Off")).all(|r| r.cells[6].buttons[0].text == "Start"));
        v.filter("Off");
        let l = machines(&all, &own, &known, 80, vec![], &mut v);
        assert!(table(&l).rows.iter().filter(|r| !r.head).all(|r| r.chips.contains(&"Off")));
    }

    #[test]
    fn a_machine_has_only_the_tabs_it_needs() {
        let hosts = machines::demo();
        let h = &hosts[0];
        let m = h.reading.machines.iter().find(|m| m.running).unwrap();
        let look = crate::net::hardware::demo(m, "pve2");
        let item = Item { key: "app x".into(), state: super::super::watch::State::Bad, title: "x has stopped".into(), on: "a".into(), text: "Port in use.".into(), place: Default::default(), action: "Restart", marks: Default::default() };
        let o = One { on: Some((h, m)), node: "Attic", name: &m.name, address: "a.lan", known: known("101"), report: None, look: Some(&look), items: &[item], weekly: String::new(), limit: 80, working: None };
        assert_eq!(o.tabs().iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), [SUMMARY, ITS_UPDATES, KEPT, HARDWARE, MANAGE]);
        assert_eq!(o.buttons().iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Open SSH", "Console", "Restart", "Shut Down"]);
        let l = summary(&o);
        let t = table(&l);
        assert_eq!(t.rows[0].cells[1].text, "x has stopped. Port in use");
        assert_eq!(t.rows[0].cells[2].buttons.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Restart", "Dismiss"]);
        assert!(t.rows.iter().any(|r| r.key == "backup"));
        let own = One { on: None, known: Known::default(), look: None, items: &[], ..o };
        assert_eq!(own.tabs().iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), [SUMMARY, MANAGE]);
        assert_eq!(table(&manage(&own, "", None)).rows.len(), 1);
    }

    #[test]
    fn apps_and_updates() {
        let all = crate::net::ubuntu::demo("alex@media-server.home.arpa", &Setup::default()).apps.unwrap();
        let seen: Vec<Seen> = all.iter().map(|a| Seen { app: a, at: "alex@web.lan", on: "web", now: None, ready: true, silent: false, web: !a.ports.is_empty(), newer: false }).collect();
        let l = apps(&seen, &[("x/1".into(), "pi".into(), "It did not answer".into(), true)], vec![], &mut View::default());
        let t = table(&l);
        assert!(t.rows[0].head && t.rows.len() == all.len() + 1);
        for r in t.rows.iter().skip(1).filter(|r| r.cells[3].dot == Some(IDLE)) {
            assert_eq!(r.cells[4].buttons.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Start"]);
        }
        let u = |name: &str, n: Option<u32>, restart| Update { key: format!("machine {name}"), icon: ic::DESKTOP, name: name.into(), system: "Ubuntu 24.04.3 LTS".into(), updates: n, security: 1, restart, newer: false, last: 0, weekly: Some(true), busy: None, problem: false };
        let l = updates(&[u("a", Some(0), false), u("b", Some(3), false), u("c", Some(0), true), u("d", None, false)], &[], vec![], &mut View::default());
        assert_eq!(table(&l).rows.iter().map(|r| r.cells[2].text.as_str()).collect::<Vec<_>>(), ["None", "3, 1 security", "Needs restart", "Not checked"]);
    }
}
