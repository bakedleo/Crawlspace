//! How a TrueNAS is doing: its own alerts, its pools with the last check of all files, and its
//! drives. And the older versions of its datasets, which ZFS calls snapshots.

use super::machines::size;
use super::watch::Marks;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    #[default]
    Note,
    Look,
    Bad,
}

/// What a TrueNAS reports by itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Alert {
    pub id: String,
    pub level: Level,
    /// Its kind, such as "ScrubFinished".
    pub class: String,
    pub text: String,
    /// In milliseconds.
    pub at: i64,
    /// The pool that it is about, or "".
    pub pool: String,
}

/// What ZFS tells of a pool: its last check for damaged files (a scrub), or the last time that the
/// data of a disk was written again (a resilver). Only the newer one of the two is known.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scrub {
    pub running: bool,
    pub resilver: bool,
    /// It ended before all was read.
    pub stopped: bool,
    pub percent: u32,
    pub start: i64,
    pub end: i64,
    pub errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pool {
    pub name: String,
    /// ONLINE, DEGRADED, FAULTED and so on.
    pub status: String,
    pub healthy: bool,
    pub detail: String,
    pub scrub: Option<Scrub>,
    /// What only older versions hold.
    pub older: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Drive {
    pub name: String,
    pub pool: String,
    /// ONLINE and so on, from its pool.
    pub status: String,
    pub errors: u64,
    /// The same, apart: read, write and checksum.
    pub counts: [u64; 3],
    pub size: u64,
    pub serial: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Health {
    pub alerts: Vec<Alert>,
    /// Those that somebody dismissed, here or on its web page.
    pub dismissed: Vec<Alert>,
    pub pools: Vec<Pool>,
    pub drives: Vec<Drive>,
    /// In seconds.
    pub up: u64,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

/// A time, which TrueNAS writes as {"$date": milliseconds}, or as text in newer versions.
pub fn date(v: &Value) -> i64 {
    v["$date"].as_i64().or_else(|| v.as_i64()).or_else(|| Some(chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok()?.timestamp_millis())).unwrap_or(0)
}

/// TrueNAS writes its alerts as HTML for its web page.
fn plain(html: &str) -> String {
    let (mut out, mut tag) = (String::new(), false);
    for c in html.chars() {
        match c {
            '<' => {
                tag = true;
                out.push(' ');
            }
            '>' if tag => tag = false,
            c if !tag => out.push(if c.is_whitespace() { ' ' } else { c }),
            _ => {}
        }
    }
    let out = out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The pool that an alert is about, or "".
fn pool_of(a: &Value, pools: &[Pool]) -> String {
    let args: Vec<&str> = a["args"].as_object().into_iter().flat_map(|o| o.values()).filter_map(|v| v.as_str()).collect();
    if let Some(p) = pools.iter().find(|p| args.contains(&p.name.as_str())) {
        return p.name.clone();
    }
    let said = plain(a["formatted"].as_str().or(a["text"].as_str()).unwrap_or_default());
    let words: Vec<&str> = said.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).collect();
    // ("Pool tank state is…" and "Space usage for pool "tank" is…")
    let named = words.windows(2).find(|w| w[0].eq_ignore_ascii_case("pool")).map(|w| w[1]);
    pools.iter().find(|p| named == Some(p.name.as_str())).map(|p| p.name.clone()).unwrap_or_default()
}

/// Those that nobody dismissed, or those that somebody did, the worst first.
fn alerts(all: &[Value], dismissed: bool, pools: &[Pool]) -> Vec<Alert> {
    let mut out: Vec<Alert> = all
        .iter()
        .filter(|a| (a["dismissed"] == true) == dismissed)
        .map(|a| Alert {
            id: text(&a["uuid"]),
            level: match a["level"].as_str().unwrap_or_default() {
                "INFO" | "NOTICE" => Level::Note,
                "WARNING" => Level::Look,
                _ => Level::Bad,
            },
            class: text(&a["klass"]),
            text: plain(a["formatted"].as_str().or(a["text"].as_str()).unwrap_or_default()),
            at: date(&a["datetime"]),
            pool: pool_of(a, pools),
        })
        .filter(|a| !a.id.is_empty() && !a.text.is_empty())
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse((a.level, a.at)));
    out
}

fn scrub(s: &Value) -> Option<Scrub> {
    let state = s["state"].as_str()?;
    if state == "NONE" || s["start_time"].is_null() {
        return None;
    }
    Some(Scrub {
        running: state == "SCANNING",
        resilver: s["function"] == "RESILVER",
        stopped: state == "CANCELED",
        percent: s["percentage"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0) as u32,
        start: date(&s["start_time"]),
        end: date(&s["end_time"]),
        errors: s["errors"].as_u64().unwrap_or(0),
    })
}

/// The drives below a part of a pool. A mirror or RAID-Z has them as children.
fn walk(v: &Value, pool: &str, out: &mut Vec<Drive>) {
    let kids = v["children"].as_array().filter(|c| !c.is_empty());
    if let Some(kids) = kids {
        return kids.iter().for_each(|k| walk(k, pool, out));
    }
    let s = &v["stats"];
    let counts = ["read_errors", "write_errors", "checksum_errors"].map(|k| s[k].as_u64().unwrap_or(0));
    let errors = counts.iter().sum();
    // (one that is gone has no name any more but that of its place)
    let name = [&v["disk"], &v["device"], &v["name"]].into_iter().map(text).find(|n| !n.is_empty()).unwrap_or_default();
    if !name.is_empty() {
        out.push(Drive { name, pool: pool.into(), status: text(&v["status"]), errors, counts, ..Default::default() });
    }
}

/// `pools` from pool.query and `disks` from disk.query.
pub fn read(alert: &[Value], pools: &[Value], disks: &[Value], up: u64) -> Health {
    let mut drives = vec![];
    let mut all = vec![];
    for p in pools {
        let name = text(&p["name"]);
        for part in ["data", "special", "dedup", "log", "cache", "spare"] {
            p["topology"][part].as_array().into_iter().flatten().for_each(|v| walk(v, &name, &mut drives));
        }
        all.push(Pool { healthy: p["healthy"] == true, status: text(&p["status"]), detail: text(&p["status_detail"]), scrub: scrub(&p["scan"]), older: 0, name });
    }
    for d in disks {
        let name = text(&d["name"]);
        let about = |one: &mut Drive| {
            one.size = d["size"].as_u64().unwrap_or(0);
            one.serial = text(&d["serial"]);
            one.model = text(&d["model"]);
        };
        match drives.iter_mut().find(|o| o.name == name) {
            Some(one) => about(one),
            None if !name.is_empty() => {
                let mut one = Drive { name, pool: text(&d["pool"]), ..Default::default() };
                about(&mut one);
                drives.push(one);
            }
            None => {}
        }
    }
    drives.sort_by(|a, b| (a.pool.is_empty(), &a.pool, a.name.len(), &a.name).cmp(&(b.pool.is_empty(), &b.pool, b.name.len(), &b.name)));
    Health { alerts: alerts(alert, false, &all), dismissed: alerts(alert, true, &all), pools: all, drives, up }
}

/// The answer of disk.temperatures, in whole degrees.
pub fn temperature(v: &Value, disk: &str) -> Option<i64> {
    let t = &v[disk];
    [t, &t["temperature"], &t["temp"], &t["temp_c"]].into_iter().find_map(|t| t.as_f64()).map(|t| t.round() as i64).filter(|t| (1..150).contains(t))
}

impl Drive {
    /// 0 good, 2 problem, 3 not in use; and the word for it, the same one as on the TrueNAS.
    pub fn state(&self) -> (i32, String) {
        if self.pool.is_empty() {
            return (3, "Not in use".into());
        }
        match self.status.as_str() {
            "" | "ONLINE" | "AVAIL" | "INUSE" if self.errors == 0 => (0, "Online".into()),
            "" | "ONLINE" | "AVAIL" | "INUSE" => (2, if self.errors == 1 { "1 error".into() } else { format!("{} errors", self.errors) }),
            "OFFLINE" => (2, "Offline".into()),
            "REMOVED" => (2, "Removed".into()),
            "UNAVAIL" => (2, "Unavailable".into()),
            "DEGRADED" => (2, "Degraded".into()),
            _ => (2, "Faulted".into()),
        }
    }

    /// What that word means, or "".
    fn meaning(&self) -> &'static str {
        match self.status.as_str() {
            _ if self.pool.is_empty() => "",
            "" | "ONLINE" | "AVAIL" | "INUSE" => "",
            "OFFLINE" => "It was taken offline on the TrueNAS",
            "REMOVED" => "It was taken out, or lost its connection",
            "UNAVAIL" => "The TrueNAS can’t open it",
            "DEGRADED" => "It has too many errors, but the pool still uses it",
            _ => "It has too many errors, so the pool no longer uses it",
        }
    }

    pub fn details(&self, temp: Option<i64>) -> String {
        let mut parts = vec![];
        if self.size > 0 {
            parts.push(drive_size(self.size));
        }
        if !self.model.is_empty() {
            parts.push(self.model.clone());
        }
        parts.extend(temp.map(|t| format!("{t} °C")));
        if !self.pool.is_empty() {
            parts.push(format!("in {}", self.pool));
        }
        let mut all = parts.join(", ");
        if !self.serial.is_empty() {
            all += &format!("{}Serial number {}", if all.is_empty() { "" } else { ". " }, self.serial);
        }
        if !self.meaning().is_empty() {
            all += &format!("{}{}", if all.is_empty() { "" } else { ". " }, self.meaning());
        }
        all
    }
}

/// As it is printed on the drive, which counts in thousands.
pub fn drive_size(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 950.0 {
        let tb = gb / 1000.0;
        if (tb - tb.round()).abs() < 0.06 { format!("{:.0} TB", tb) } else { format!("{tb:.1} TB") }
    } else {
        format!("{gb:.0} GB")
    }
}

/// How bad the state of a pool or a drive is.
fn rank(status: &str) -> u64 {
    match status {
        "" | "ONLINE" | "AVAIL" | "INUSE" => 0,
        "DEGRADED" => 1,
        _ => 2,
    }
}

impl Health {
    /// What is wrong, as a key, a title, a line and how bad it is. The worst first.
    pub fn problems(&self, on: &str) -> Vec<(String, String, String, Marks)> {
        let mut all = vec![];
        for p in &self.pools {
            let drives: Vec<&Drive> = self.drives.iter().filter(|d| d.pool == p.name && d.state().0 == 2).collect();
            let names = drives.iter().map(|d| if d.serial.is_empty() { d.name.clone() } else { format!("{} (serial number {})", d.name, d.serial) }).collect::<Vec<_>>().join(", ");
            let works = match p.status.as_str() {
                "ONLINE" => "still works",
                "DEGRADED" => "is degraded: it still works, but another failed disk can mean that files are lost",
                _ => "does not work",
            };
            if !drives.is_empty() {
                let many = drives.len() > 1;
                let mut marks = Marks::from([("pool".to_string(), rank(&p.status))]);
                for d in &drives {
                    // (the name of a drive can be another one after a restart)
                    let id = if d.serial.is_empty() { &d.name } else { &d.serial };
                    marks.insert(format!("errors {id}"), d.errors);
                    marks.insert(format!("state {id}"), rank(&d.status));
                }
                let how = |d: &Drive| {
                    let errors = if d.errors == 1 { "1 error".to_string() } else { format!("{} errors", d.errors) };
                    match (d.meaning().is_empty(), d.errors) {
                        (true, n) if n > 0 => format!("has {errors}"),
                        (false, n) if n > 0 => format!("is {}, {errors}", d.state().1.to_lowercase()),
                        _ => format!("is {}", d.state().1.to_lowercase()),
                    }
                };
                let title = match &drives[..] {
                    [d] => format!("Disk {} in pool {} {}", d.name, p.name, how(d)),
                    all => format!("{} disks in pool {} have problems: {}", all.len(), p.name, all.iter().map(|d| format!("{} {}", d.name, how(d))).collect::<Vec<_>>().join("; ")),
                };
                // (one that is only away may have nothing wrong with it)
                let away = drives.iter().all(|d| ["OFFLINE", "REMOVED", "UNAVAIL"].contains(&d.status.as_str()));
                let them = if many { "them" } else { "it" };
                let advice = if away { format!("Connect {them} again or replace {them}") } else { format!("Replace {them} soon") };
                all.push((format!("drive {on} {}", p.name), title, format!("{names}. The pool {works}. {advice}"), marks));
            } else if !p.status.is_empty() && p.status != "ONLINE" {
                all.push((format!("pool {on} {}", p.name), format!("Pool {} is {}", p.name, p.status.to_lowercase()), format!("It {works}. {}", p.detail).trim().trim_end_matches('.').to_string(), [("pool".to_string(), rank(&p.status)), (p.detail.clone(), 1)].into()));
            }
            if let Some(s) = p.scrub.as_ref().filter(|s| s.errors > 0) {
                all.push((format!("files {on} {}", p.name), format!("Pool {} has damaged files", p.name), format!("The last scrub found {} that could not be repaired. The web page of the TrueNAS names the files", if s.errors == 1 { "1 error".into() } else { format!("{} errors", s.errors) }), [("errors".to_string(), s.errors)].into()));
            }
        }
        // (the drives and pools above have said it already)
        let same = ["VolumeStatus", "ScrubFinished", "ScrubPaused", "ZpoolCapacity", "ZpoolCapacityWarning", "ZpoolCapacityCritical", "ZpoolCapacityNotice"];
        for a in self.alerts.iter().filter(|a| a.level > Level::Note && !same.contains(&a.class.as_str())) {
            all.push((format!("alert {on} {}", a.id), a.text.trim_end_matches('.').to_string(), String::new(), [(a.text.clone(), 1)].into()));
        }
        all
    }

    /// The warnings that somebody dismissed as an alert of the TrueNAS: the id of the alert, and the
    /// keys that it stands for. Not while another alert about the same is still there.
    pub fn dismissed_as(&self, on: &str) -> Vec<(String, Vec<String>)> {
        let about = |a: &Alert| -> Vec<String> {
            match a.class.as_str() {
                _ if a.pool.is_empty() => vec![],
                "VolumeStatus" => vec![format!("drive {on} {}", a.pool), format!("pool {on} {}", a.pool)],
                c if c.starts_with("ZpoolCapacity") => vec![format!("space {on} {}", a.pool)],
                _ => vec![],
            }
        };
        let open: Vec<String> = self.alerts.iter().flat_map(about).collect();
        self.dismissed.iter().map(|a| (a.id.clone(), about(a))).filter(|(_, k)| !k.is_empty() && !k.iter().any(|k| open.contains(k))).collect()
    }
}

impl Scrub {
    /// Its title, a line about it, a dot and a word.
    pub fn about(&self, when: impl Fn(i64) -> String) -> (String, i32, &'static str) {
        let what = if self.errors == 0 { "No errors".to_string() } else { format!("{} could not be repaired", if self.errors == 1 { "1 error".into() } else { format!("{} errors", self.errors) }) };
        if self.running {
            return (format!("{}% done. Started {}", self.percent, when(self.start)), 1, "Running");
        }
        if self.stopped {
            return (format!("Stopped {} before the end", when(self.end.max(self.start))), 3, "Stopped");
        }
        (format!("{}{}. {what}", when(self.end), took((self.end - self.start) / 1000)), if self.errors == 0 { 0 } else { 2 }, if self.errors == 0 { "Good" } else { "Problem" })
    }
}

pub fn took(seconds: i64) -> String {
    let (h, m) = (seconds / 3600, seconds / 60);
    match (h, m) {
        (_, ..1) => String::new(),
        (0, 1) => ", took a minute".into(),
        (0, m) => format!(", took {m} minutes"),
        (1, _) => ", took an hour".into(),
        (h, _) => format!(", took {h} hours"),
    }
}

/// "12 days", "5 hours" or "a few minutes".
pub fn since(seconds: u64) -> String {
    match seconds {
        172_800.. => format!("{} days", seconds / 86_400),
        86_400.. => "a day".into(),
        7200.. => format!("{} hours", seconds / 3600),
        3600.. => "an hour".into(),
        600.. => format!("{} minutes", seconds / 60),
        _ => "a few minutes".into(),
    }
}

// ---------------------------------------------------------------- older versions

/// What Crawlspace calls the versions from before it changes permissions.
pub const BEFORE: &str = "crawlspace-before-";

/// How long those are kept, in days. 0: until the user deletes them.
pub const KEEP: [u32; 5] = [7, 30, 90, 365, 0];

pub fn keep_text(days: u32) -> String {
    match days {
        0 => "Until I Delete Them".into(),
        365 => "One Year".into(),
        n => format!("{n} Days"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Version {
    /// dataset@name
    pub id: String,
    /// What only this one holds, in bytes.
    pub used: u64,
    /// In seconds.
    pub at: i64,
    /// TrueNAS or a backup still needs it, so it can't go.
    pub held: bool,
}

/// How those are called that Crawlspace has made each night, without a backup. (The ones for a
/// backup have another name, so that neither of the two ends what the other needs.)
pub const NIGHT: &str = "crawlspace-night-%Y-%m-%d_%H-%M";

/// How many days these can stay, and how many it is at first.
pub const STAYS: [u32; 5] = [7, 14, 30, 60, 90];
pub const STAYS_FIRST: u32 = 14;

/// The nightly snapshots of a dataset: how long each stays, and the hour by the clock of the TrueNAS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keep {
    pub days: u32,
    pub hour: u32,
}

/// A dataset with nightly snapshots by Crawlspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Night {
    pub dataset: String,
    pub days: u32,
    pub hour: u32,
    /// When the last one was taken, in seconds, or 0.
    pub at: i64,
}

pub fn night(task: &Value) -> Option<Night> {
    let many = match task["lifetime_unit"].as_str()? { "WEEK" => 7, "MONTH" => 30, "YEAR" => 365, _ => 1 };
    (task["naming_schema"] == NIGHT && task["enabled"] == true).then_some(Night {
        dataset: task["dataset"].as_str()?.into(),
        days: task["lifetime_value"].as_u64()? as u32 * many,
        hour: task["schedule"]["hour"].as_str().and_then(|h| h.parse().ok()).unwrap_or(1),
        at: date(&task["state"]["datetime"]) / 1000,
    })
}

/// What made them, which tells how long they stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Made {
    Before,
    /// For the backup.
    Nightly,
    /// Each night, without a backup.
    Night,
    /// By a task in TrueNAS.
    Schedule,
    /// By somebody.
    Hand,
}

impl Made {
    /// By itself. These are shown together.
    pub fn comes_and_goes(self) -> bool {
        matches!(self, Made::Nightly | Made::Night | Made::Schedule)
    }

    pub fn together(self) -> &'static str {
        match self {
            Made::Nightly => "Nightly for the Backup",
            Made::Night => "Nightly",
            _ => "By a Snapshot Task in TrueNAS",
        }
    }
}

impl Version {
    pub fn read(v: &Value) -> Option<Version> {
        let p = &v["properties"];
        let raw = |k: &str| p[k]["rawvalue"].as_str().and_then(|r| r.parse::<i64>().ok()).or_else(|| p[k]["parsed"].as_i64());
        let id = v["id"].as_str().or(v["name"].as_str())?.to_string();
        id.contains('@').then(|| Version { used: raw("used").unwrap_or(0).max(0) as u64, at: raw("creation").unwrap_or_else(|| date(&p["creation"]["parsed"]) / 1000), held: v["holds"].as_object().is_some_and(|h| !h.is_empty()), id })
    }

    pub fn name(&self) -> &str {
        self.id.split_once('@').map_or("", |(_, n)| n)
    }

    pub fn dataset(&self) -> &str {
        self.id.split_once('@').map_or("", |(d, _)| d)
    }

    pub fn made(&self) -> Made {
        let n = self.name();
        // (as in copies::SCHEMA)
        let dated = |rest: &str| rest.len() >= 10 && rest.as_bytes()[..10].iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() });
        match n {
            _ if n.starts_with(BEFORE) => Made::Before,
            _ if n.strip_prefix("crawlspace-night-").is_some_and(dated) => Made::Night,
            _ if n.strip_prefix("crawlspace-").is_some_and(dated) => Made::Nightly,
            _ if n.strip_prefix("auto-").is_some_and(dated) => Made::Schedule,
            _ => Made::Hand,
        }
    }

    pub fn title(&self) -> String {
        match self.name().strip_prefix(BEFORE).map(|r| r.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('-')) {
            Some("reset") => "Before Permissions Were Reset".into(),
            Some("take-over") => "Before Shares Were Taken Over".into(),
            Some(_) => "Before Permissions Changed".into(),
            None => self.name().into(),
        }
    }

    /// When Crawlspace deletes it, in seconds.
    pub fn goes(&self, days: u32) -> Option<i64> {
        (self.made() == Made::Before && days > 0).then(|| self.at + days as i64 * 86_400)
    }
}

/// Those of Crawlspace that are older than what the user wants to keep.
pub fn too_old(all: &[Version], days: u32, now: i64) -> Vec<String> {
    // (a time of 0 was not understood)
    all.iter().filter(|v| v.at > 0 && !v.held && v.goes(days).is_some_and(|g| g < now)).map(|v| v.id.clone()).collect()
}

/// In the order of the page: those that somebody decides about one by one, then those that come
/// and go by themselves together.
pub fn groups(all: &[Version]) -> Vec<(Made, Vec<&Version>)> {
    let mut all: Vec<&Version> = all.iter().collect();
    all.sort_by_key(|v| std::cmp::Reverse(v.at));
    let mut out: Vec<(Made, Vec<&Version>)> = vec![];
    for v in all {
        let m = v.made();
        match out.iter_mut().find(|(o, _)| *o == m && m.comes_and_goes()) {
            Some((_, g)) => g.push(v),
            None => out.push((m, vec![v])),
        }
    }
    out
}

/// What a version holds alone. Two that hold the same share it, and then neither says so.
pub fn holds(bytes: u64) -> String {
    if bytes < 1 << 20 { "Uses almost nothing".into() } else { format!("Uses {}", size(bytes)) }
}

/// Where a folder of an SMB share shows the files as they were: by the folder of ZFS, and by the
/// name that Windows gives to earlier versions.
pub fn places(host: &str, share: &str, v: &Version) -> Vec<String> {
    let when = chrono::DateTime::from_timestamp(v.at, 0).map(|t| t.format("@GMT-%Y.%m.%d-%H.%M.%S").to_string());
    let base = format!(r"\\{host}\{share}");
    [Some(format!(r"{base}\.zfs\snapshot\{}", v.name())), when.map(|w| format!(r"{base}\{w}"))].into_iter().flatten().collect()
}

/// What the demo shows: one drive of four has errors.
pub fn demo() -> Health {
    let now = chrono::Utc::now().timestamp_millis();
    let drive = |name: &str, errors, serial: &str| Drive { name: name.into(), pool: "tank".into(), status: "ONLINE".into(), errors, counts: [0, 0, errors], size: 4_000_787_030_016, serial: serial.into(), model: "Example 4000N".into() };
    Health {
        alerts: vec![
            Alert { id: "1".into(), level: Level::Bad, class: "VolumeStatus".into(), text: "Pool tank: one or more devices has experienced an unrecoverable error.".into(), at: now - 3 * 3_600_000, pool: "tank".into() },
            Alert { id: "2".into(), level: Level::Note, class: "HasUpdate".into(), text: "A TrueNAS update is available. Go to System Settings, Update to download and apply it.".into(), at: now - 20 * 3_600_000, pool: String::new() },
        ],
        pools: vec![Pool { name: "tank".into(), status: "ONLINE".into(), healthy: false, scrub: Some(Scrub { start: now - 3 * 86_400_000, end: now - 3 * 86_400_000 + 9 * 3_600_000, percent: 100, ..Default::default() }), older: 310 << 30, ..Default::default() }],
        drives: vec![drive("sda", 0, "ZX100012"), drive("sdb", 0, "ZX100027"), drive("sdc", 0, "ZX100031"), drive("sdd", 3, "ZX100042")],
        dismissed: vec![],
        up: 12 * 86_400,
    }
}

/// The older versions of any dataset of the demo.
pub fn demo_versions(dataset: &str) -> Vec<Version> {
    let now = chrono::Utc::now().timestamp();
    let day = 86_400;
    let v = |name: String, ago: i64, mb: u64| Version { id: format!("{dataset}@{name}"), used: mb << 20, at: now - ago, held: false };
    let mut all = vec![v(format!("{BEFORE}reset-{}", now - day), day, 22 << 10), v("before-cleanup".into(), 60 * day, 7 << 10)];
    all.extend((0..30).map(|i| v(chrono::DateTime::from_timestamp(now - i * day, 0).unwrap_or_default().format("crawlspace-%Y-%m-%d_02-00").to_string(), i * day + 3600, 300)));
    all
}

/// Snapshots for a backup on the first TrueNAS that are older than they should get. TrueNAS itself
/// only deletes those from the hour that is planned now, so the ones of Back Up Now and of another
/// hour would stay for good. `copies`: what each copy of the dataset has, also one that was ended.
/// The newest that a copy has in common stays with all after it, as the next time goes on from it.
/// Nothing goes while a copy is not finished: it goes on from the one that it began with.
pub fn left_behind(first: &[Version], copies: &[Vec<Version>], days: u32, now: i64) -> Vec<String> {
    let nightly = |v: &&Version| v.made() == Made::Nightly && v.at > 0;
    // (a backup can also go on from one of Keep One Each Night)
    let common = |c: &Vec<Version>| first.iter().filter(|v| nightly(v) || v.made() == Made::Night && v.at > 0).filter(|v| c.iter().any(|o| o.name() == v.name())).map(|v| v.at).max();
    let Some(needed) = copies.iter().map(common).collect::<Option<Vec<i64>>>().and_then(|all| all.into_iter().min()) else { return vec![] };
    // (a day more, so that TrueNAS can do it first)
    first.iter().filter(nightly).filter(|v| days > 0 && !v.held && v.at < needed && v.at + (days as i64 + 1) * 86_400 < now).map(|v| v.id.clone()).collect()
}

/// Snapshots for backups of a dataset that has none any more. `copies`: what each ended copy has. It
/// keeps the newest that both have, to resume from. One that was never complete needs all of them.
pub fn leftover(first: &[Version], copies: &[Vec<Version>]) -> Vec<Version> {
    let mut needed = vec![];
    for c in copies {
        let common = first.iter().filter(|v| c.iter().any(|o| o.name() == v.name())).max_by_key(|v| v.at);
        let Some(v) = common else { return vec![] };
        needed.push(&v.id);
    }
    first.iter().filter(|v| v.made() == Made::Nightly && !v.held && !needed.contains(&&v.id)).cloned().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn leftover_snapshots_are_those_that_no_ended_copy_needs() {
        let v = |d: &str, n: &str, at: i64| Version { id: format!("{d}@{n}"), used: 1, at, held: false };
        let n = |i: i64| format!("crawlspace-2027-01-{i:02}_02-00");
        let first = [v("tank/a", &n(1), 1), v("tank/a", &n(2), 2), v("tank/a", &n(3), 3), v("tank/a", "mine", 4)];
        let names = |copies: &[Vec<Version>]| leftover(&first, copies).iter().map(|v| v.at).collect::<Vec<_>>();
        assert_eq!(names(&[]), [1, 2, 3]);
        assert_eq!(names(&[vec![v("b/a", &n(1), 1), v("b/a", &n(2), 2)]]), [1, 3]);
        // the first copy was stopped, and goes on from the snapshot that it began with
        assert!(names(&[vec![]]).is_empty());
    }

    #[test]
    fn old_snapshots_of_a_backup_go_but_never_one_that_it_needs() {
        let day = 86_400;
        let v = |d: &str, n: &str, at: i64| Version { id: format!("{d}@{n}"), used: 1, at: at * day, held: false };
        let n = |i: i64| format!("crawlspace-2027-01-{i:02}_20-26");
        let first: Vec<Version> = (1..=20).map(|i| v("tank/a", &n(i), i)).chain([v("tank/a", "mine", 1), v("tank/a", "crawlspace-night-2027-01-01_01-00", 1)]).collect();
        let has = |days: &[i64]| days.iter().map(|i| v("pool/backups/x", &n(*i), *i)).collect::<Vec<_>>();
        let gone = |copies: &[Vec<Version>], days| left_behind(&first, copies, days, 21 * day).len();
        // 1 to 12 are more than 8 days old
        assert_eq!((gone(&[has(&[19, 20])], 7), gone(&[has(&[19, 20])], 30), gone(&[has(&[20])], 0)), (12, 0, 0));
        // a copy that is behind still needs the third one
        assert_eq!(gone(&[has(&[20]), has(&[2, 3])], 7), 2);
        // not finished, nothing in common, or no copy at all
        assert_eq!((gone(&[has(&[20]), vec![]], 7), gone(&[has(&[30])], 7), gone(&[], 7)), (0, 0, 0));
        // the backup took one that is kept each night anyway
        let night = |d: &str| v(d, "crawlspace-night-2027-01-15_01-00", 15);
        let with: Vec<Version> = first.iter().cloned().chain([night("tank/a")]).collect();
        assert_eq!(left_behind(&with, &[vec![night("pool/backups/x")]], 7, 21 * day).len(), 12);
        let held: Vec<Version> = first.iter().cloned().map(|v| Version { held: true, ..v }).collect();
        assert!(left_behind(&held, &[has(&[20])], 7, 21 * day).is_empty());
    }

    use super::*;
    use serde_json::json;

    fn pools() -> Vec<Value> {
        let disk = |name: &str, status: &str, read: u64| json!({ "type": "DISK", "disk": name, "device": format!("{name}1"), "status": status, "children": [], "stats": { "read_errors": read, "write_errors": 0, "checksum_errors": 0 } });
        vec![json!({ "name": "tank", "status": "ONLINE", "healthy": false, "status_detail": "One or more devices has experienced an error.",
            "scan": { "function": "SCRUB", "state": "FINISHED", "start_time": { "$date": 1_000_000 }, "end_time": { "$date": 33_400_000 }, "percentage": 99.9, "errors": 0 },
            "topology": { "data": [{ "type": "RAIDZ1", "name": "raidz1-0", "children": [disk("sdb", "ONLINE", 0), disk("sdd", "ONLINE", 3)], "stats": {} }], "log": [], "cache": [], "spare": [], "special": [], "dedup": [] } })]
    }

    #[test]
    fn nightly_ones_without_a_backup() {
        let t = |schema: &str, unit: &str| json!({ "dataset": "tank/photos", "naming_schema": schema, "enabled": true, "lifetime_value": 2, "lifetime_unit": unit });
        assert_eq!([night(&t(NIGHT, "WEEK")), night(&t(NIGHT, "DAY")), night(&t(crate::core::copies::SCHEMA, "DAY"))].map(|n| n.map(|n| (n.dataset, n.days))), [Some(("tank/photos".into(), 14)), Some(("tank/photos".into(), 2)), None]);
        let v = |n: &str| Version { id: format!("tank/photos@{n}"), used: 0, at: 5, held: false };
        assert_eq!([v("crawlspace-night-2027-01-01_01-00").made(), v("crawlspace-2027-01-01_02-00").made(), v("crawlspace-night").made()], [Made::Night, Made::Nightly, Made::Hand]);
        assert_eq!(v("crawlspace-night-2027-01-01_01-00").goes(30), None);
    }

    #[test]
    fn reads_drives_pools_and_alerts() {
        let disks = [json!({ "name": "sdd", "size": 4_000_787_030_016u64, "serial": "ZX1", "model": null }), json!({ "name": "sda", "size": 64_000_000_000u64, "serial": "B" }), json!({ "name": "sdb", "size": 4_000_787_030_016u64 })];
        let alert = [
            json!({ "uuid": "1", "klass": "NewVersion", "level": "INFO", "formatted": "A new <b>version</b><br>is there.", "dismissed": false, "datetime": { "$date": 5 } }),
            json!({ "uuid": "2", "klass": "SMART", "level": "CRITICAL", "formatted": "Device: /dev/sdd, 8 Currently unreadable sectors.", "dismissed": false, "datetime": { "$date": 6 } }),
            json!({ "uuid": "3", "klass": "X", "level": "CRITICAL", "formatted": "Old", "dismissed": true, "datetime": { "$date": 7 } }),
        ];
        let h = read(&alert, &pools(), &disks, 90_000);
        assert_eq!(h.drives.iter().map(|d| (d.name.as_str(), d.state().1)).collect::<Vec<_>>(), [("sdb", "Online".to_string()), ("sdd", "3 errors".into()), ("sda", "Not in use".into())]);
        assert_eq!(h.drives[1].details(temperature(&json!({ "sdd": 41.4 }), "sdd")), "4 TB, 41 °C, in tank. Serial number ZX1");
        assert_eq!(temperature(&json!({ "sdd": null }), "sdd"), None);
        assert_eq!(h.alerts.iter().map(|a| (a.level, a.text.as_str())).collect::<Vec<_>>(), [(Level::Bad, "Device: /dev/sdd, 8 Currently unreadable sectors."), (Level::Note, "A new version is there.")]);
        let all = h.problems("nas");
        assert_eq!(all.iter().map(|p| p.1.as_str()).collect::<Vec<_>>(), ["Disk sdd in pool tank has 3 errors", "Device: /dev/sdd, 8 Currently unreadable sectors"]);
        assert_eq!(all[0].2, "sdd (serial number ZX1). The pool still works. Replace it soon");
        assert_eq!(h.pools[0].scrub.as_ref().unwrap().about(|_| "Today".into()), ("Today, took 9 hours. No errors".into(), 0, "Good"));
        assert_eq!(since(h.up), "a day");
    }

    #[test]
    fn a_dismissed_alert_stands_for_a_warning() {
        let a = |id: &str, class: &str, text: &str, args: Value, dismissed: bool| json!({ "uuid": id, "klass": class, "level": "CRITICAL", "formatted": text, "args": args, "dismissed": dismissed, "datetime": { "$date": 5 } });
        let on = |all: &[Value]| read(all, &pools(), &[], 0).dismissed_as("nas");
        let full = a("1", "ZpoolCapacityCritical", "Space usage for pool \"tank\" is 98%.", Value::Null, true);
        assert_eq!(on(&[full.clone(), a("2", "VolumeStatus", "x", json!({ "volume": "tank" }), true)]), [("1".to_string(), vec!["space nas tank".to_string()]), ("2".into(), vec!["drive nas tank".into(), "pool nas tank".into()])]);
        assert_eq!(on(&[full, a("3", "ZpoolCapacityWarning", "x", json!({ "volume": "tank" }), false)]), []);
        assert_eq!(on(&[a("4", "ZpoolCapacityWarning", "Space usage for pool \"tank2\" is 90%.", Value::Null, true), a("5", "SMART", "x", json!({ "volume": "tank" }), true)]), []);
    }

    #[test]
    fn the_state_of_a_disk_has_the_word_of_the_truenas() {
        let one = |all: &[(&str, u64)]| {
            let drives = all.iter().map(|(s, errors)| Drive { name: "sde".into(), pool: "tank".into(), status: s.to_string(), errors: *errors, ..Default::default() }).collect::<Vec<_>>();
            let h = Health { pools: vec![Pool { name: "tank".into(), status: "DEGRADED".into(), ..Default::default() }], drives, ..Default::default() };
            let p = h.problems("nas").remove(0);
            (h.drives[0].state().1, h.drives[0].details(None), p.1, p.2)
        };
        let (word, details, title, text) = one(&[("FAULTED", 40)]);
        assert_eq!((word.as_str(), details.as_str()), ("Faulted", "in tank. It has too many errors, so the pool no longer uses it"));
        assert_eq!((title.as_str(), text.as_str()), ("Disk sde in pool tank is faulted, 40 errors", "sde. The pool is degraded: it still works, but another failed disk can mean that files are lost. Replace it soon"));
        let (word, _, title, text) = one(&[("OFFLINE", 0)]);
        assert_eq!((word.as_str(), title.as_str()), ("Offline", "Disk sde in pool tank is offline"));
        assert!(text.ends_with(". Connect it again or replace it"));
        let title = |all: &[(&str, u64)]| one(all).2;
        assert_eq!(title(&[("DEGRADED", 9), ("DEGRADED", 2)]), "2 disks in pool tank have problems: sde is degraded, 9 errors; sde is degraded, 2 errors");
        assert_eq!(title(&[("ONLINE", 1), ("ONLINE", 2)]), "2 disks in pool tank have problems: sde has 1 error; sde has 2 errors");
        assert_eq!(title(&[("FAULTED", 1), ("REMOVED", 0)]), "2 disks in pool tank have problems: sde is faulted, 1 error; sde is removed");
    }

    #[test]
    fn a_degraded_pool_without_a_known_drive_is_told() {
        let h = read(&[], &[json!({ "name": "tank", "status": "DEGRADED", "status_detail": "Something.", "scan": null, "topology": {} })], &[], 0);
        assert_eq!(h.problems("nas")[0].1, "Pool tank is degraded");
        assert!(read(&[], &[], &[], 0).problems("nas").is_empty());
    }

    fn v(name: &str, at: i64, used: u64) -> Version {
        Version { id: format!("tank/a@{name}"), used, at, held: false }
    }

    #[test]
    fn only_those_of_crawlspace_go() {
        let day = 86_400;
        let all = [v("crawlspace-before-reset-17", day, 9), v("crawlspace-before-permissions-18", 31 * day, 9), v("crawlspace-2026-12-02_02-00", day, 1), v("auto-2026-12-02_02-00", day, 1), v("before-cleanup", day, 1), Version { held: true, ..v("crawlspace-before-reset-19", day, 9) }, v("crawlspace-before-reset-x", 0, 1)];
        assert_eq!(too_old(&all, 30, 32 * day), ["tank/a@crawlspace-before-reset-17"]);
        assert!(too_old(&all, 0, 900 * day).is_empty() && too_old(&all, 30, 31 * day).is_empty());
        assert_eq!(all.iter().map(Version::made).collect::<Vec<_>>()[..5], [Made::Before, Made::Before, Made::Nightly, Made::Schedule, Made::Hand]);
        assert_eq!((all[0].title().as_str(), all[1].title().as_str(), all[4].title().as_str()), ("Before Permissions Were Reset", "Before Permissions Changed", "before-cleanup"));
        let read = Version::read(&json!({ "id": "tank/a@x", "properties": { "used": { "rawvalue": "2048", "parsed": 2048 }, "creation": { "rawvalue": "77", "parsed": { "$date": 77000 } } }, "holds": {} })).unwrap();
        assert_eq!(read, v("x", 77, 2048));
    }

    #[test]
    fn nightly_ones_are_together() {
        let all = [v("crawlspace-2026-12-02_02-00", 2, 1), v("mine", 5, 1), v("crawlspace-2026-12-03_02-00", 3, 1), v("mine-2", 1, 1)];
        assert_eq!(groups(&all).iter().map(|(_, g)| g.len()).collect::<Vec<_>>(), [1, 2, 1]);
        assert_eq!(places("nas.lan", "photos", &v("x", 0, 0)), [r"\\nas.lan\photos\.zfs\snapshot\x", r"\\nas.lan\photos\@GMT-1970.01.01-00.00.00"]);
    }
}
