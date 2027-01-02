//! The pages about everything at once: the overview, the activity, the schedule and the
//! notifications. And two that belong to Proxmox: a host, and what a machine has to go back to.

use super::hardware::{snapshot_name, Snapshot};
use super::health::{since, STAYS};
use super::history::{About, Event, History};
use super::machines::{size, Host, Link};
use super::pages::{count, host_name, meter, open_end, processor};
use super::settings::Night;
use super::sheet::{ic, section, tab, upper, when, Line, Meter, Sheet, Tab, Tile, BAD, GOOD, LOOK};
use super::table::{btn, buttons, cell, choice, col, dim, plain, row, state, switch, Btn, Cell, Col, List, Row, View};
use super::watch::{Item, Place, Space, State, Warn, LIMITS, NOTIFY};
use super::weekly::{Weekly, DAYS};
use crate::net::hardware::Look;

// ---------------------------------------------------------------- overview

pub struct Overview<'a> {
    /// What runs now (backups::runs, and machines that are made).
    pub running: Vec<Row>,
    pub items: &'a [Item],
    /// Keys of items whose button was pressed and that are being solved.
    pub busy: &'a [String],
    pub hosts: Vec<&'a Host>,
    /// Each TrueNAS: its address, name, version, pools, and what is wrong with reaching it.
    pub nas: &'a [(String, String, String, Vec<Space>, String)],
    pub limit: u32,
}

fn icon_of(i: &Item) -> &'static str {
    match i.key.split(' ').next().unwrap_or_default() {
        "drive" | "pool" | "files" => ic::STORAGE,
        "space" if i.action.is_empty() => ic::STORAGE,
        "space" => ic::DESKTOP,
        "share" => ic::SHARE,
        "copy" | "backup" => ic::SHIELD,
        "app" => ic::APPS,
        "host" => ic::SERVER,
        _ => ic::WARNING,
    }
}

const RUNNING: [Col; 4] = [col("", 210), col("", 0), col("", 100), col("", 70).right()];

/// The problems as a table. What solves one is its first button.
pub fn problems(items: &[Item], busy: &[String]) -> Line {
    let rows = items.iter().filter(|i| i.state == State::Bad).map(|i| {
        let first = if i.action.is_empty() { (i.place != Place::Nowhere).then(|| btn("Open")) } else { Some(btn(i.action).off(busy.contains(&i.key))) };
        let mut r = row(format!("item {}", i.key), &i.title, vec![cell(&i.title).icon(icon_of(i)), dim(&i.on), buttons(first.into_iter().chain([btn("Dismiss")]))]);
        r.opens = i.place != Place::Nowhere;
        r
    });
    let mut l = plain("problems", vec![col("", 0), col("", 130), col("", 200).right()], rows.collect());
    if let Some(t) = &mut l.table {
        t.wraps = true;
    }
    l
}

pub fn overview(o: &Overview) -> Sheet {
    let mut l = vec![];
    if o.hosts.is_empty() && o.nas.is_empty() {
        l.push(Line::row("set up", ic::SERVER, "No Server Yet", "Add a Proxmox host or a TrueNAS, and this page shows how they are").act("Set Up Crawlspace").first());
        return Sheet { title: "Overview".into(), lines: l, ..Default::default() };
    }
    let bad = o.items.iter().filter(|i| i.state == State::Bad).count();
    if bad > 0 {
        section(&mut l, "Problems", "");
        l.push(problems(o.items, o.busy));
    }
    if !o.running.is_empty() {
        section(&mut l, "Running", "");
        l.push(plain("running", RUNNING.to_vec(), o.running.clone()));
    }
    let mut hosts = vec![];
    for h in &o.hosts {
        if h.reading.nodes.is_empty() {
            let (state, text) = if let Link::Failed(_) = h.link { (BAD, "Not connected") } else { (LOOK, "Connecting…") };
            hosts.push(Tile { key: format!("host {}/", h.id), icon: ic::SERVER, title: h.name.clone(), sub: h.address.clone(), state, state_text: text.into(), meters: vec![] });
        }
        for n in &h.reading.nodes {
            let mut t = Tile { key: format!("host {}/{}", h.id, n.name), icon: ic::SERVER, title: host_name(h, &n.name), sub: super::fleet::on_it(h, &n.name), state: GOOD, state_text: "Online".into(), meters: vec![] };
            if !n.online {
                (t.state, t.state_text) = (BAD, "No answer".into());
            } else {
                let (used, total) = n.stores.iter().fold((0, 0), |(u, t), s| (u + s.used, t + s.total));
                t.meters = vec![processor(n.cpu, None), meter("Memory", n.memory_used, n.memory, 95)];
                if total > 0 {
                    t.meters.push(Meter { bad: n.stores.iter().any(|s| s.percent() >= o.limit), ..meter("Storage", used, total, 101) });
                }
            }
            hosts.push(t);
        }
    }
    if !hosts.is_empty() {
        section(&mut l, "Hosts", "");
        l.push(Line::tiles("hosts", hosts));
    }
    if !o.nas.is_empty() {
        section(&mut l, "Storage", "");
        let tiles = o.nas.iter().map(|(address, name, version, pools, problem)| {
            let sick = o.items.iter().any(|i| i.state == State::Bad && i.on == *name && ["drive ", "pool ", "files "].iter().any(|k| i.key.starts_with(k)));
            let (state, word) = match () {
                _ if !problem.is_empty() => (BAD, "Not connected"),
                _ if pools.is_empty() => (LOOK, "Connecting…"),
                _ if sick => (BAD, "Problem"),
                _ => (GOOD, "Online"),
            };
            Tile { key: format!("nas {address}"), icon: ic::STORAGE, title: name.clone(), sub: if version.is_empty() { "TrueNAS".into() } else { format!("TrueNAS {version}") }, state, state_text: word.into(), meters: pools.iter().map(|p| meter(&p.name, p.used, p.total, o.limit)).collect() }
        });
        l.push(Line::tiles("storage", tiles.collect()));
    }
    Sheet { title: "Overview".into(), state: if bad > 0 { BAD } else { GOOD }, state_text: well(bad), lines: l, ..Default::default() }
}

/// Also above the menu.
pub fn well(bad: usize) -> String {
    if bad > 0 { count(bad, "problem", "problems") } else { "All is well".into() }
}

// ---------------------------------------------------------------- activity

pub const ACTIVITY: &str = "activity";

pub fn event_key(e: &Event) -> String {
    format!("event {} {}", e.at, e.title)
}

fn took(s: i64) -> String {
    match s {
        0 => String::new(),
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

pub fn activity(running: Vec<Row>, h: &History, v: &mut View) -> Vec<Line> {
    let mut l = vec![];
    if !running.is_empty() {
        section(&mut l, "Running", "");
        l.push(plain("running", RUNNING.to_vec(), running));
        section(&mut l, "Finished", "");
    }
    let rows = h.latest(usize::MAX).map(|e| {
        let icon = match e.about {
            About::Machine => ic::DESKTOP,
            About::Updates => ic::DOWNLOAD,
            About::Share => ic::SHARE,
            About::Access => ic::KEY,
            About::Backup => ic::SHIELD,
            About::App => ic::APPS,
            About::Disk => ic::STORAGE,
        };
        let (dot, word) = if e.failed { (BAD, "Failed") } else { (GOOD, "Done") };
        let mut r = row(event_key(e), &e.title, vec![dim(upper(&when(e.at))).by(-e.at as f64), cell(&e.title).icon(icon), dim(&e.on), dim(took(e.took)).by(e.took as f64), state(dot, word), buttons((!e.text.is_empty()).then(|| btn("Log")))]).picks(true).chip("Failed", e.failed);
        r.opens = !e.text.is_empty();
        r.words = e.text.clone();
        r
    });
    l.extend(
        List {
            key: ACTIVITY,
            cols: vec![col("When", 124), col("What", 0), col("Where", 120), col("Took", 72).wide(), col("State", 76), col("", 50).right()],
            chips: vec![("Failed", Some(BAD))],
            rows: rows.collect(),
            bulk: vec![btn("Remove")],
            empty: ("Nothing Yet".into(), "What Crawlspace changes on your servers appears here".into()),
            ..Default::default()
        }
        .lines(v),
    );
    l
}

/// What one of them wrote.
pub fn event(e: &Event) -> Sheet {
    let (state, word) = if e.failed { (BAD, "Failed") } else { (GOOD, "Done") };
    let at = [upper(&when(e.at)), e.on.clone(), took(e.took)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
    Sheet { title: e.title.clone(), state, state_text: word.into(), buttons: vec![btn("Remove")], lines: vec![Line::hint("when", at), Line::log("log", &e.text)], ..Default::default() }
}

// ---------------------------------------------------------------- settings

fn setting(key: &str, name: &str, about: impl Into<String>, last: Cell) -> Row {
    row(key, name, vec![cell(name), dim(about), last])
}

fn settings(key: &'static str, rows: Vec<Row>) -> Line {
    let mut l = plain(key, vec![col("", 210), col("", 0), col("", 210).right()], rows);
    if let Some(t) = &mut l.table {
        t.wraps = true;
    }
    l
}

pub struct Schedule<'a> {
    pub night: &'a Night,
    pub weekly: &'a Weekly,
    pub snapshots: bool,
    /// What has another time or number of days now: datasets, and machines. And whether some of it
    /// keeps its snapshots for longer, so that they would go.
    pub other: (usize, usize, bool),
    /// The snapshots from before permissions change stay for another number of days.
    pub before: bool,
    /// The Proxmox hosts whose script is too old for another time.
    pub old: Vec<String>,
    pub busy: bool,
}

pub const SCRUBS: [(Option<u32>, &str); 5] = [(None, "As Set on TrueNAS"), (Some(1), "Day 1 at 06:00"), (Some(8), "Day 8 at 06:00"), (Some(15), "Day 15 at 06:00"), (Some(0), "Never")];

/// For how many days, with the one that is set.
pub fn stays(now: u32) -> Vec<u32> {
    let mut all: Vec<u32> = STAYS.iter().copied().chain([now]).collect();
    all.sort_unstable();
    all.dedup();
    all
}

pub fn hours() -> Vec<String> {
    (0..24).map(|h| format!("{h:02}:00")).collect()
}

pub fn schedule(s: &Schedule) -> Vec<Line> {
    let (n, w) = (s.night, s.weekly);
    let mut l = vec![];
    section(&mut l, "Every Night", "Snapshots, dataset backups and machine backups");
    let days = stays(n.days);
    let mut r = vec![
        setting("night hour", "Time", "", choice(hours(), n.hour.min(23) as usize)),
        setting("night days", "Keep Snapshots and Backups", "", choice(days.iter().map(|d| format!("{d} Days")).collect(), days.iter().position(|d| *d == n.days).unwrap_or(0))),
        setting("night datasets", "New Datasets Get", "", choice(vec!["Nightly Snapshots".into(), "Nothing".into()], !n.datasets as usize)),
        setting("night machines", "New Machines Get", "", choice(vec!["Nightly Backup".into(), "Nothing".into()], !n.machines as usize)),
    ];
    let (sets, vms, longer) = s.other;
    if sets + vms > 0 || s.before {
        let mut what: Vec<String> = [(sets, "dataset", "datasets"), (vms, "machine", "machines")].iter().filter(|w| w.0 > 0).map(|w| count(w.0, w.1, w.2)).collect();
        if s.before {
            what.push("snapshots from before permissions change".into());
        }
        let what = super::pages::and(what);
        let all = format!("Use {:02}:00 and {} days for all?{}", n.hour, n.days, if longer { " Snapshots and backups that are older than that are deleted" } else { "" });
        r.push(setting("night other", "Not on This Schedule", upper(&what), buttons([btn("Use for All").ask(all, "Use for All").off(s.busy)])));
    }
    if !s.old.is_empty() {
        r.push(setting("night old", "Proxmox Command", format!("Run it again for {}, or machine backups stay at 03:00 and 30 days", s.old.join(", ")), buttons([btn("Connections")])));
    }
    l.push(settings("night", r));
    section(&mut l, "Every Week", "Ubuntu servers that take part, on the Updates page");
    let off = |mut r: Row| {
        r.cells[2].off = !w.on;
        r
    };
    l.push(settings(
        "week",
        vec![
            setting("week on", "Update Servers", if w.on { "If this PC is off then, it starts when Crawlspace is open again" } else { "" }, switch(w.on)),
            off(setting("week day", "Day", "", choice(DAYS.iter().map(|d| d.to_string()).collect(), w.day.min(6) as usize))),
            off(setting("week hour", "Time", "", choice(hours(), w.hour.min(23) as usize))),
            off(setting("week restart", "Restart When Needed", "", switch(w.restart))),
            setting("week snapshot", "Take a Snapshot First", "Before every update. Kept for 7 days", switch(s.snapshots)),
        ],
    ));
    section(&mut l, "Every Month", "");
    l.push(settings("month", vec![setting("month scrub", "Scrub All Pools", "", choice(SCRUBS.iter().map(|s| s.1.to_string()).collect(), SCRUBS.iter().position(|s| s.0 == n.scrub).unwrap_or(0)))]));
    l
}

pub const CLEAR: [(u32, &str); 4] = [(30, "30 Days"), (90, "90 Days"), (365, "A Year"), (0, "Never")];

/// `dismissed`: with when.
pub fn notifications(w: &Warn, clear: u32, dismissed: &[(Item, i64)]) -> Vec<Line> {
    let mut l = vec![settings(
        "notifications",
        vec![
            setting("notify about", "Notify Me About", "", choice(NOTIFY.iter().map(|n| n.1.to_string()).collect(), NOTIFY.iter().position(|n| n.0 == w.about).unwrap_or(0))),
            setting("notify limit", "Low Space From", "Pools, Proxmox storage and disks of servers", choice(LIMITS.iter().map(|l| format!("{l}% Full")).collect(), LIMITS.iter().position(|l| *l == w.limit).unwrap_or(1))),
            setting("notify quiet", "Quiet During Full Screen", "Critical problems still come through", switch(w.quiet)),
            setting("notify clear", "Clear Activity After", "", choice(CLEAR.iter().map(|c| c.1.to_string()).collect(), CLEAR.iter().position(|c| c.0 == clear).unwrap_or(1))),
        ],
    )];
    if !dismissed.is_empty() {
        section(&mut l, "Dismissed", "They come back when they get worse");
        l.push(quiet(dismissed));
    }
    l
}

/// The warnings that the user dismissed and that are still true.
pub fn quiet(all: &[(Item, i64)]) -> Line {
    let mut l = plain("dismissed", vec![col("", 0), col("", 130), col("", 110).right()], all.iter().map(|(i, _)| {
        let mut r = row(format!("item {}", i.key), &i.title, vec![cell(&i.title).icon(icon_of(i)), dim(&i.on), buttons([btn("Show Again")])]);
        r.opens = i.place != Place::Nowhere;
        r
    }).collect());
    if let Some(t) = &mut l.table {
        t.wraps = true;
    }
    l
}

// ---------------------------------------------------------------- one Proxmox host

pub struct OneHost<'a> {
    pub host: &'a Host,
    pub node: &'a str,
    pub limit: u32,
    /// Its updates. None while they are asked for.
    pub packages: Option<&'a Result<(Vec<String>, bool), String>>,
    pub log: &'a [String],
    pub busy: Option<&'a str>,
}

pub fn host_tabs(o: &OneHost) -> Vec<Tab> {
    let n = o.host.reading.nodes.iter().find(|n| n.name == o.node);
    let updates = match o.packages {
        Some(Ok((p, _))) => p.len(),
        _ => n.map_or(0, |n| n.updates as usize),
    };
    vec![tab("Summary", 0, None), tab("Updates", updates, (updates > 0).then_some(LOOK))]
}

pub fn host(o: &OneHost, which: usize) -> Sheet {
    let (h, name) = (o.host, host_name(o.host, o.node));
    let mut s = Sheet { title: name.clone(), tabs: host_tabs(o), tab: which, note: o.busy.unwrap_or_default().into(), ..Default::default() };
    let address = h.ssh_name(o.node).unwrap_or_else(|| h.address.split(':').next().unwrap_or_default().into());
    let Some(n) = h.reading.nodes.iter().find(|n| n.name == o.node && n.online) else {
        (s.state, s.state_text) = (BAD, "No answer".into());
        let why = if let Link::Failed(why) = &h.link { open_end(why) } else { "It is off or does not answer".into() };
        s.tabs.truncate(1);
        s.tab = 0;
        s.buttons = vec![btn("Open Web Page")];
        s.lines = vec![facts(vec![fact("address", "Address", &address, None), fact("problem", "Problem", why, None)])];
        return s;
    };
    (s.state, s.state_text) = (GOOD, "Online".into());
    s.buttons = h.ssh_name(o.node).map(|_| btn("Open SSH").first()).into_iter().chain([btn("Open Web Page"), btn("Add Machine")]).collect();
    if which == 1 {
        s.lines = updates(o, &name);
        return s;
    }
    let mut l = vec![Line::meters("live", ic::PULSE, "", vec![processor(n.cpu, (n.cpus > 0).then_some(n.cpus)), meter("Memory", n.memory_used, n.memory, 95)]), Line::gap("below live")];
    let mut r = vec![fact("system", "System", format!("Proxmox {}{}", h.reading.version, if n.uptime > 0 { format!(", on for {}", since(n.uptime)) } else { String::new() }), None), fact("address", "Address", &address, None), fact("machines", "Machines", super::fleet::on_it(h, &n.name), None)];
    if !h.reading.cluster.is_empty() {
        r.push(fact("cluster", "Cluster", &h.reading.cluster, None));
    }
    l.push(facts(r));
    if !n.stores.is_empty() {
        section(&mut l, "Storage", "");
        l.push(plain("stores", vec![col("Name", 0), col("Used", 220)], n.stores.iter().map(|s| row(format!("store {}", s.name), &s.name, vec![cell(&s.name).icon(ic::STORAGE), super::table::bar(super::pages::of(s.used, s.total), s.percent() as f32 / 100.0, s.percent() >= o.limit)])).collect()));
    }
    s.lines = l;
    s
}

fn fact(key: &str, name: &str, value: impl Into<String>, act: Option<Btn>) -> Row {
    row(key, name, vec![dim(name), cell(value), buttons(act)])
}

fn facts(rows: Vec<Row>) -> Line {
    let mut l = plain("facts", vec![col("", 130), col("", 0), col("", 180).right()], rows);
    if let Some(t) = &mut l.table {
        t.wraps = true;
    }
    l
}

fn updates(o: &OneHost, name: &str) -> Vec<Line> {
    let mut r = vec![];
    let check = || btn("Check Now").off(o.busy.is_some());
    match o.packages {
        None => r.push(fact("updates", "Updates", "Asking the host…", None)),
        Some(Err(why)) => {
            let mut f = fact("updates", "Updates", open_end(why), Some(check()));
            f.cells[1].bad = true;
            r.push(f);
        }
        Some(Ok((p, _))) if p.is_empty() => r.push(fact("updates", "Updates", "None", Some(check()))),
        Some(Ok((p, _))) => {
            let ask = format!("Install {} on {name}? Its machines stay on", count(p.len(), "update", "updates"));
            r.push(row("updates", "Updates", vec![dim("Updates"), cell(p.len().to_string()), buttons([check(), btn("Update Now").first().ask(ask, "Update").off(o.busy.is_some())])]));
        }
    }
    if let Some(Ok((_, true))) = o.packages {
        r.push(fact("restart", "Restart", "Needed for its new kernel. Shut its machines down first, then restart it on the Proxmox web page", None));
    }
    let mut l = vec![facts(r)];
    if !o.log.is_empty() {
        section(&mut l, "Log", "");
        l.push(Line::log("log", o.log.join("\n")));
    }
    if let Some(Ok((p, _))) = o.packages {
        if !p.is_empty() {
            section(&mut l, "Packages", "");
            l.push(Line::log("packages", p.join("\n")));
        }
    }
    l
}

// ---------------------------------------------------------------- snapshots and backup of a machine

pub struct Kept<'a> {
    pub look: &'a Look,
    /// The name for a new snapshot, while one is typed.
    pub naming: Option<&'a str>,
    /// The app may set up the nightly backup.
    pub can_plan: bool,
    pub night: &'a Night,
    /// A backup of it that runs now (backups::runs).
    pub running: Option<Row>,
    pub busy: bool,
}

/// What its nightly backup can be: off, or to one of the storages.
pub fn backup_choices(l: &Look) -> Vec<String> {
    std::iter::once("Off".to_string()).chain(l.backup_stores.iter().map(|s| format!("Nightly Backup to {s}"))).collect()
}

fn snapshot(s: &Snapshot, busy: bool) -> Row {
    let back = btn("Go Back").ask(format!("Go back to {}? What changed on this machine since then is lost. Files on a TrueNAS stay as they are", when(s.at)), "Go Back");
    row(format!("snapshot {}", s.name), s.title(), vec![cell(s.title()).icon(ic::CAMERA), dim(upper(&when(s.at))).by(-s.at as f64), dim(s.stays()), buttons([back.off(busy), btn("Delete").ask("Delete this snapshot? The machine stays as it is", "Delete").off(busy)])])
}

pub fn kept(k: &Kept) -> Vec<Line> {
    let look = k.look;
    let mut l = vec![];
    if let Some(r) = &k.running {
        l.push(plain("running", RUNNING.to_vec(), vec![r.clone()]));
        l.push(Line::gap("below running"));
    }
    let busy = k.busy;
    let mut r = vec![];
    if look.backup_stores.is_empty() {
        r.push(fact("no store", "Backup", "Proxmox has no storage for backups yet, such as a backup server", None));
    } else {
        let now = look.nightly.as_ref().and_then(|(n, _)| look.backup_stores.iter().position(|s| s == n)).map_or(0, |i| i + 1);
        let mut c = row("nightly", "Backup", vec![dim("Backup"), choice(backup_choices(look), now), Cell::default()]);
        c.cells[1].off = busy || !k.can_plan;
        r.push(c);
        if !k.can_plan {
            r.push(fact("no plan", "", "Run the command under Connections again on Proxmox to change this", Some(btn("Connections"))));
        }
        if let Some((_, at)) = &look.nightly {
            r.push(fact("schedule", "Schedule", format!("Every night at {at}, kept for {} days", look.nightly_days.unwrap_or(k.night.days)), Some(btn("Change for All"))));
        }
        r.push(fact("last", "Last Backup", look.backups.first().map_or("None".into(), |b| format!("{}, {}", upper(&when(b.at)), size(b.size))), Some(btn("Back Up Now").off(busy))));
    }
    l.push(facts(r));
    section(&mut l, "Snapshots", "On the same storage as the machine");
    if k.naming.is_none() {
        l.last_mut().unwrap().buttons = vec![btn("Take Snapshot").off(busy)];
    }
    if let Some(n) = k.naming {
        let fine = snapshot_name(n).is_some();
        l.push(Line::typed("name", ic::CAMERA, "Name", if n.is_empty() || fine { "Such as before-new-database" } else { "Begin with a letter, and use letters, digits, - and _ only" }, n).bad(!n.is_empty() && !fine));
        let mut b = Line::row("take", "", "", "");
        b.buttons = vec![btn("Take Snapshot").first().off(!fine || busy), btn("Cancel")];
        b.show = super::sheet::Show::Heading;
        l.push(b);
        l.push(Line::gap("below take"));
    }
    if look.snapshots.is_empty() {
        l.push(Line::row("no snapshot", ic::CAMERA, "No Snapshots", ""));
    } else {
        l.push(plain("snapshots", vec![col("Name", 0), col("Taken", 130), col("Kept", 130).wide(), col("", 150).right()], look.snapshots.iter().map(|s| snapshot(s, busy)).collect()));
    }
    if !look.backups.is_empty() {
        section(&mut l, "Backups", "");
        l.push(plain(
            "backups",
            vec![col("Taken", 0), col("Storage", 140), col("Size", 80), col("", 100).right()],
            look.backups
                .iter()
                .map(|b| {
                    let ask = format!("Put the whole machine back to {}? Its disks of now are replaced, and it is off until that is done", when(b.at));
                    row(format!("backup {}", b.id), when(b.at), vec![cell(upper(&when(b.at))).icon(ic::SHIELD), dim(b.id.split(':').next().unwrap_or_default()), dim(size(b.size)).by(b.size as f64), buttons([btn("Restore").ask(ask, "Restore").off(busy)])])
                })
                .collect(),
        ));
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{history, machines};

    fn item(key: &str, title: &str, action: &'static str) -> Item {
        Item { key: key.into(), state: State::Bad, title: title.into(), on: "web".into(), text: "More.".into(), place: Place::Machine("a/1".into()), action, marks: Default::default() }
    }

    fn rows(l: &Line) -> &[Row] {
        &l.table.as_ref().unwrap().rows
    }

    #[test]
    fn the_overview_leaves_out_what_is_empty() {
        let hosts = machines::demo();
        let o = |items: &[Item], running| {
            let s = overview(&Overview { running, items, busy: &[], hosts: hosts.iter().collect(), nas: &[], limit: 80 });
            let heads = s.lines.iter().filter(|l| l.show == super::super::sheet::Show::Heading).map(|l| l.title.clone()).collect::<Vec<_>>();
            (s, heads)
        };
        let (s, heads) = o(&[], vec![]);
        assert_eq!((s.state_text.as_str(), heads), ("All is well", vec!["Hosts".to_string()]));
        let (s, heads) = o(&[item("app web x", "x has stopped", "Restart"), item("drive web tank", "Disk sdd has 3 errors", "")], vec![row("stop copy a", "a", vec![cell("a")])]);
        assert_eq!((s.state_text.as_str(), heads), ("2 problems", vec!["Problems".into(), "Running".into(), "Hosts".to_string()]));
        let words = |r: &Row| r.cells[2].buttons.iter().map(|b| b.text.clone()).collect::<Vec<_>>();
        let p = s.lines.iter().find(|l| l.key == "problems").unwrap();
        assert_eq!((words(&rows(p)[0]), words(&rows(p)[1])), (vec!["Restart".into(), "Dismiss".into()], vec!["Open".into(), "Dismiss".to_string()]));
        assert!(overview(&Overview { running: vec![], items: &[], busy: &[], hosts: vec![], nas: &[], limit: 80 }).lines[0].action.starts_with("Set Up"));
    }

    #[test]
    fn activity_has_the_newest_first() {
        let h = history::demo(1_800_000_000);
        let l = activity(vec![], &h, &mut View::default());
        let t = l.iter().find(|l| l.table.is_some()).unwrap();
        assert_eq!(rows(t).len(), h.events.len());
        assert_eq!(rows(t)[0].key, event_key(h.events.last().unwrap()));
    }

    #[test]
    fn the_schedule_says_what_differs() {
        let (n, w) = (Night::default(), Weekly::default());
        let s = |other| schedule(&Schedule { night: &n, weekly: &w, snapshots: true, other, before: false, old: vec![], busy: false });
        let has = |l: &[Line]| rows(l.iter().find(|l| l.key == "night").unwrap()).iter().find(|r| r.key == "night other").map(|r| (r.cells[1].text.clone(), r.cells[2].buttons[0].question.clone()));
        assert_eq!(has(&s((0, 0, false))), None);
        let (text, ask) = has(&s((2, 1, true))).unwrap();
        assert_eq!(text, "2 datasets and 1 machine");
        assert!(ask.ends_with("are deleted"), "{ask}");
    }

    #[test]
    fn a_host_and_what_a_machine_keeps() {
        let hosts = machines::demo();
        let p = Ok((vec!["a 1".to_string()], true));
        let o = OneHost { host: &hosts[0], node: &hosts[0].reading.nodes[0].name, limit: 80, packages: Some(&p), log: &[], busy: None };
        assert_eq!(host(&o, 0).tabs[1].count, "1");
        assert_eq!(host(&o, 1).lines[0].table.as_ref().unwrap().rows.len(), 2);
        let look = crate::net::hardware::demo(&hosts[0].reading.machines[0], "pve2");
        let n = Night::default();
        let k = |naming| kept(&Kept { look: &look, naming, can_plan: true, night: &n, running: None, busy: false });
        assert!(!k(None).iter().any(|l| l.key == "name"));
        let l = k(Some("x!"));
        assert!(l.iter().find(|l| l.key == "name").unwrap().bad && l.iter().find(|l| l.key == "take").unwrap().buttons[0].off);
        for w in [Warn::default()] {
            assert_eq!(notifications(&w, 90, &[]).len(), 1);
            assert_eq!(notifications(&w, 90, &[(item("x", "y", ""), 5)]).len(), 4);
        }
    }
}
