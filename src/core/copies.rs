//! Copies of datasets on another TrueNAS. The one with the copy fetches it each night, so that the
//! copy can still be used when the first one is gone, and so that nothing on the first one can
//! change it. Older versions stay as snapshots.

use super::machines::size;
use super::nas::{Dataset, Reading};
use super::watch::{Item, State as Is, Warn};
use chrono::{DateTime, Local, TimeZone};
use serde_json::Value;

/// How snapshots for copies are called, on both sides.
pub const SCHEMA: &str = "crawlspace-%Y-%m-%d_%H-%M";

/// What the names of our replication tasks begin with.
const TASK: &str = "Crawlspace backup of ";

/// The dataset that copies are put in, in each pool.
pub const FOLDER: &str = "backups";

/// How many days older versions can stay.
pub const DAYS: [u32; 5] = [7, 14, 30, 60, 90];

pub const DAY: i64 = 24 * 3600 * 1000;

/// A dataset that is a copy, or will be once the first one is through.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Copy {
    /// Such as tank/backups/truenas-photos.
    pub id: String,
    /// Empty until there is something.
    pub path: String,
    pub used: u64,
    /// None: it is not renewed any more, and stays as it is.
    pub task: Option<Task>,
    /// No copy was ever through, so it has no files yet.
    pub empty: bool,
}

/// What renews it each night.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Task {
    pub id: i64,
    /// The dataset, such as tank/photos, and the TrueNAS that it is on.
    pub source: String,
    pub host: String,
    pub days: u32,
    pub hour: u32,
    pub went: Went,
    /// It is turned off, so it does not run at night.
    pub off: bool,
    /// When that was, in milliseconds since 1970.
    pub at: Option<i64>,
    pub why: String,
    /// There is a whole copy.
    pub whole: bool,
    /// How far it is while it runs.
    pub moved: Moved,
}

/// How much of a copy went over, as far as the TrueNAS says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Moved {
    pub percent: Option<u8>,
    /// In bytes. 0: not known.
    pub sent: u64,
    pub total: u64,
}

impl Moved {
    /// From the state of a replication task, or from the job that runs it.
    fn read(state: &Value, job: &Value) -> Moved {
        let p = &state["progress"];
        let n = |new: &str, old: &str| p[new].as_u64().or(p[old].as_u64()).unwrap_or(0);
        let (sent, total) = (n("bytes_sent", "current"), n("bytes_total", "total"));
        let percent = if total > 0 { Some(sent as f64 * 100.0 / total as f64) } else { job["progress"]["percent"].as_f64().filter(|p| *p > 0.0) };
        Moved { percent: percent.map(|p| p.clamp(0.0, 100.0) as u8), sent, total }
    }

    /// "12 GB of 38 GB", or "".
    pub fn text(&self) -> String {
        if self.total == 0 { String::new() } else { super::pages::of(self.sent.min(self.total), self.total) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Went {
    #[default]
    Waiting,
    Running,
    Good,
    Bad,
    /// The user stopped it. The next night it goes on.
    Stopped,
    Off,
}

pub fn task_name(source: &str, host: &str) -> String {
    format!("{TASK}{source} on {host}")
}

/// Our own replication tasks out of all of them, with their target.
pub fn task(v: &Value) -> Option<(String, Task)> {
    if !v["name"].as_str()?.starts_with(TASK) || v["direction"] != "PULL" {
        return None;
    }
    let s = &v["state"];
    // (a job that waits in line is not in the state yet)
    let running = s["state"] == "RUNNING" || v["job"]["state"] == "RUNNING" || v["job"]["state"] == "WAITING";
    let went = match s["state"].as_str().unwrap_or_default() {
        _ if running => Went::Running,
        _ if v["enabled"] == false => Went::Off,
        "FINISHED" => Went::Good,
        "ERROR" | "HOLD" => Went::Bad,
        _ => Went::Waiting,
    };
    let hour = v["schedule"]["hour"].as_str().and_then(|h| h.parse().ok()).unwrap_or(2);
    let task = Task {
        id: v["id"].as_i64()?,
        source: v["source_datasets"][0].as_str()?.into(),
        host: v["ssh_credentials"]["attributes"]["host"].as_str().map(String::from).or_else(|| Some(v["name"].as_str()?.rsplit_once(" on ")?.1.into()))?.to_lowercase(),
        days: v["lifetime_value"].as_u64().unwrap_or(30) as u32,
        hour,
        went,
        off: v["enabled"] == false,
        at: s["datetime"]["$date"].as_i64(),
        why: s["error"].as_str().or(s["reason"].as_str()).unwrap_or_default().trim().into(),
        whole: s["last_snapshot"].is_string(),
        moved: if went == Went::Running { Moved::read(s, &v["job"]) } else { Moved::default() },
    };
    Some((v["target_dataset"].as_str()?.into(), task))
}

/// It is where copies are.
pub fn is_inside(id: &str) -> bool {
    id.split_once('/').is_some_and(|(_, r)| r.starts_with(&format!("{FOLDER}/")))
}

/// Takes the copies out of the datasets, so that nothing shares them or changes their permissions.
/// `unfinished`: those that were ended during the first time. TrueNAS makes a copy read-only only
/// when it is through, so they look like any other dataset.
pub fn split(datasets: &mut Vec<Dataset>, tasks: Vec<(String, Task)>, unfinished: &[String]) -> Vec<Copy> {
    let mut all: Vec<Copy> = tasks.into_iter().map(|(id, t)| Copy { id, task: Some(t), ..Default::default() }).collect();
    datasets.retain(|d| {
        if let Some(c) = all.iter_mut().find(|c| c.id == d.id) {
            c.path = d.path.clone();
            c.used = d.used;
            return false;
        }
        let empty = unfinished.contains(&d.id);
        if empty || d.read_only && is_inside(&d.id) {
            all.push(Copy { id: d.id.clone(), path: d.path.clone(), used: d.used, task: None, empty });
            return false;
        }
        true
    });
    // (what holds nothing but copies is no dataset to share either)
    let empty = |d: &Dataset, rest: &[Dataset]| d.name() == FOLDER && d.id.split('/').count() == 2 && all.iter().any(|c| c.id.starts_with(&format!("{}/", d.id))) && !rest.iter().any(|o| o.id.starts_with(&format!("{}/", d.id)));
    if let Some(i) = (0..datasets.len()).find(|i| empty(&datasets[*i], datasets)) {
        datasets.remove(i);
    }
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all
}

/// The name for a new copy that nothing has yet: never into something that is there.
pub fn target(taken: &[String], pool: &str, host: &str, source: &str) -> String {
    let first = first_name(pool, host, source);
    let free = |n: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    std::iter::once(first.clone()).chain((2..).map(|i| format!("{first}-{i}"))).find(free).unwrap_or(first)
}

fn first_name(pool: &str, host: &str, source: &str) -> String {
    let short = host.split('.').next().unwrap_or(host).to_lowercase();
    let rest = source.split_once('/').map_or(source, |(_, r)| r).replace('/', "-");
    format!("{pool}/{FOLDER}/{short}-{rest}")
}

/// Where a copy goes once it is used in place of the first one: beside the other datasets of its
/// pool, under the name of the first one if that is free. `hosts`: the short names of all TrueNAS,
/// for a copy that is not renewed any more.
pub fn own_name(c: &Copy, taken: &[String], hosts: &[String]) -> String {
    let name = match &c.task {
        Some(t) => t.source.rsplit('/').next().unwrap_or_default().to_string(),
        None => hosts.iter().find_map(|h| c.name().strip_prefix(&format!("{}-", h.to_lowercase()))).unwrap_or(c.name()).to_string(),
    };
    std::iter::once(name.clone()).chain((2..).map(|i| format!("{name}-{i}"))).find(|n| is_free(&c.at(n), taken)).unwrap_or(name)
}

/// (ZFS tells upper from lower case, and people and Windows don't)
pub fn is_free(id: &str, taken: &[String]) -> bool {
    !taken.iter().any(|t| t.eq_ignore_ascii_case(id))
}

/// How a stop is remembered: TrueNAS itself only says that the copy failed then.
pub fn stop_mark(on: &str, id: &str, at: i64) -> String {
    format!("copy {on}/{id} {at}")
}

impl Copy {
    /// A failure that was a stop by the user is none.
    pub fn mark_stopped(&mut self, on: &str, marks: &[String], stopping: bool) {
        let id = self.id.clone();
        if let Some(t) = self.task.as_mut().filter(|t| t.went == Went::Bad) {
            if stopping || t.at.is_some_and(|at| marks.contains(&stop_mark(on, &id, at))) {
                t.went = Went::Stopped;
            }
        }
    }

    /// It is not renewed any more, and by its name it was made from this dataset.
    pub fn is_left_from(&self, host: &str, source: &str) -> bool {
        let first = first_name(self.id.split('/').next().unwrap_or_default(), host, source);
        self.task.is_none() && self.id.strip_prefix(&first).is_some_and(|r| r.is_empty() || r.strip_prefix('-').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
    }

    /// The dataset with this name in the pool of the copy.
    pub fn at(&self, name: &str) -> String {
        format!("{}/{name}", self.id.split('/').next().unwrap_or_default())
    }

    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or_default()
    }

    /// The dot, the word beside it, and a line about it.
    pub fn about(&self, now: DateTime<Local>) -> (Went, &'static str, String) {
        if self.task.is_none() && self.empty {
            return (Went::Off, "Not finished", format!("{}, {}. The first copy was ended before it was through", self.id, size(self.used)));
        }
        let Some(t) = &self.task else { return (Went::Off, "Not renewed", format!("{}, {}. An older copy that stays as it is", self.id, size(self.used))) };
        let of = format!("Copy of {} on {}", t.source, t.host);
        let when = t.at.map(|at| when(at, now)).unwrap_or_default();
        match t.went {
            Went::Running if t.moved.total > 0 => (Went::Running, "Copying…", format!("{of}. {} copied", t.moved.text())),
            Went::Running => (Went::Running, "Copying…", if !self.path.is_empty() { format!("{of}, {}", size(self.used)) } else { format!("{of}. The first time takes a while, as everything is copied") }),
            Went::Good if t.whole => (Went::Good, "Up to date", format!("{of}, {}. Last copied {when}", size(self.used))),
            Went::Good => (Went::Good, "Nothing new", format!("{of}. Last looked {when}")),
            Went::Bad => (Went::Bad, "Failed", format!("{of}. It failed {when}. {}", sentence(&t.why))),
            Went::Stopped => (Went::Stopped, "Stopped", format!("{of}. You stopped it {when}. The next time is at {:02}:15", t.hour)),
            Went::Waiting => (Went::Waiting, "Waiting", format!("{of}. The next time is at {:02}:15", t.hour)),
            Went::Off => (Went::Off, "Turned off", format!("{of}. Nothing new is copied until it is turned on again")),
        }
    }

    /// What to warn about. A copy that is days old is as bad as one that failed.
    pub fn watch(&self, on: &str, now: i64, w: &Warn) -> Option<Item> {
        let t = self.task.as_ref().filter(|t| w.backups && t.went != Went::Off)?;
        let old = t.at.map_or(0, |at| (now - at) / DAY);
        let name = t.source.rsplit('/').next().unwrap_or(&t.source);
        let what = if t.went == Went::Bad { "failed" } else { "old" };
        let (state, title, text) = match t.went {
            Went::Bad => (Is::Bad, format!("The Backup of {name} Failed"), format!("{} on {} was not copied to {on}. {}", t.source, t.host, sentence(&t.why))),
            Went::Good | Went::Waiting if old >= 3 => (Is::Bad, format!("The Backup of {name} Is {old} Days Old"), format!("{on} did not copy {} from {} since then. Open it on the Backups page and press Back Up Now.", t.source, t.host)),
            Went::Good => (Is::Fine, String::new(), String::new()),
            _ => (Is::Near, String::new(), String::new()),
        };
        Some(Item { key: format!("copy {on} {}", self.id), state, title, text, place: Default::default(), action: "", marks: super::watch::mark(what) })
    }
}

/// What TrueNAS says about a failure, as one sentence.
fn sentence(why: &str) -> String {
    let line = why.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("The TrueNAS does not say why");
    let short: String = line.chars().take(300).collect();
    if short.ends_with(['.', '!', '?']) { short } else { format!("{short}.") }
}

/// "today at 02:15"
fn when(at: i64, now: DateTime<Local>) -> String {
    let Some(at) = Local.timestamp_millis_opt(at).single() else { return "at a time that is not known".into() };
    match (now.date_naive() - at.date_naive()).num_days() {
        0 => format!("today at {}", at.format("%H:%M")),
        1 => format!("yesterday at {}", at.format("%H:%M")),
        _ => format!("on {} at {}", at.format("%Y-%m-%d"), at.format("%H:%M")),
    }
}

/// Where a dataset can be copied to: the TrueNAS and the pool, with what is free.
pub struct Place {
    pub nas: String,
    pub pool: String,
    pub free: u64,
    /// A copy that is there already, to go on with, and how much it has.
    pub into: Option<(String, u64)>,
}

/// `of`: the host and the dataset, for a single one. What is left of an earlier copy of it comes first.
pub fn places<'a>(all: impl Iterator<Item = (&'a String, &'a Reading)>, but: &str, of: Option<(&str, &str)>) -> Vec<Place> {
    let mut out: Vec<Place> = vec![];
    for (a, r) in all.filter(|(a, _)| a.as_str() != but) {
        for p in &r.pools {
            let free = r.space.iter().find(|s| s.name == *p).map_or(0, |s| s.total.saturating_sub(s.used));
            let left = r.copies.iter().filter(|c| c.id.split('/').next() == Some(p) && of.is_some_and(|(host, source)| c.is_left_from(host, source)));
            out.extend(left.map(|c| Some((c.id.clone(), c.used))).chain([None]).map(|into| Place { nas: a.clone(), pool: p.clone(), free, into }));
        }
    }
    out.sort_by_key(|p| (p.into.is_none(), std::cmp::Reverse(p.free)));
    out
}

/// Why this does not fit there.
pub fn no_room(used: u64, free: u64) -> Option<String> {
    (used + used / 20 > free).then(|| format!("The dataset has {}, and only {} are free there.", size(used), size(free)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(state: Value) -> Value {
        json!({ "id": 3, "name": task_name("tank/photos", "nas.lan"), "direction": "PULL", "enabled": true, "source_datasets": ["tank/photos"], "target_dataset": "pool/backups/nas-photos", "lifetime_value": 30, "schedule": { "minute": "15", "hour": "3" }, "ssh_credentials": { "id": 1, "attributes": { "host": "NAS.lan" } }, "state": state, "job": null })
    }

    #[test]
    fn a_used_copy_gets_the_name_of_the_first_one() {
        let c = |source: Option<&str>| Copy { id: "pool/backups/nas-media-photos".into(), task: source.map(|s| Task { source: s.into(), ..Default::default() }), ..Default::default() };
        let taken = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(own_name(&c(Some("tank/media/photos")), &[], &[]), "photos");
        assert_eq!(own_name(&c(Some("tank/photos")), &taken(&["pool/Photos", "pool/photos-2", "tank/photos-3"]), &[]), "photos-3");
        assert_eq!(own_name(&c(None), &[], &taken(&["other", "nas"])), "media-photos");
        assert_eq!((own_name(&c(None), &[], &[]), c(None).at("x")), ("nas-media-photos".into(), "pool/x".into()));
    }

    #[test]
    fn copies_are_no_datasets() {
        let d = |id: &str, read_only| Dataset { id: id.into(), path: format!("/mnt/{id}"), read_only, ..Default::default() };
        let mut all = vec![d("pool/backups", false), d("pool/backups/nas-old", true), d("pool/backups/nas-photos", true), d("pool/music", false), d("pool/x", true)];
        let copies = split(&mut all, [row(json!({ "state": "PENDING" })), json!({ "name": "Other", "direction": "PULL" })].iter().filter_map(task).collect(), &[]);
        assert_eq!(all.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["pool/music", "pool/x"]);
        assert_eq!(copies.iter().map(|c| (c.name(), c.task.is_some())).collect::<Vec<_>>(), [("nas-old", false), ("nas-photos", true)]);
        // one that is used now can be written to: it is a dataset like the others
        let mut all = vec![d("pool/backups", false), d("pool/backups/nas-photos", false)];
        assert!(split(&mut all, vec![], &[]).is_empty() && all.len() == 2);
        // one that was ended during the first time looks the same, and is still a copy
        let left = split(&mut all, vec![], &["pool/backups/nas-photos".to_string()]);
        assert!(all.is_empty() && left[0].empty && left[0].is_left_from("nas", "tank/photos") && left[0].about(Local::now()).1 == "Not finished");
    }

    #[test]
    fn never_into_something_that_is_there() {
        let taken = ["pool/backups/nas-photos".to_string(), "pool/backups/nas-photos-2".into()];
        assert_eq!(target(&taken, "pool", "nas.lan", "tank/photos"), "pool/backups/nas-photos-3");
        assert_eq!(target(&[], "pool", "nas.lan", "tank/family/photos"), "pool/backups/nas-family-photos");
        assert!(no_room(100 << 30, 104 << 30).is_some() && no_room(100 << 30, 106 << 30).is_none());
    }

    #[test]
    fn what_is_left_of_a_copy_comes_first() {
        let c = |id: &str, task: bool| Copy { id: format!("pool/backups/{id}"), used: 7, task: task.then(Task::default), ..Default::default() };
        let is = |id: &str| c(id, false).is_left_from("NAS.lan", "tank/photos");
        assert!(is("nas-photos") && is("nas-photos-2") && !is("nas-photos-old") && !is("nas-photos-") && !is("nas-photos2") && !c("nas-photos", true).is_left_from("nas.lan", "tank/photos"));
        let r = Reading { pools: vec!["big".into(), "pool".into()], copies: vec![c("nas-photos", false), c("nas-music", false)], ..Default::default() };
        let all = [("a".to_string(), Reading::default()), ("b".to_string(), r)];
        let found = |of| places(all.iter().map(|(a, r)| (a, r)), "a", of).into_iter().map(|p| (p.pool, p.into)).collect::<Vec<_>>();
        assert_eq!(found(Some(("nas.lan", "tank/photos"))), [("pool".to_string(), Some(("pool/backups/nas-photos".to_string(), 7))), ("big".into(), None), ("pool".into(), None)]);
        assert_eq!(found(None).len(), 2);
    }

    #[test]
    fn says_how_it_went() {
        let now = Local.with_ymd_and_hms(2026, 5, 6, 12, 0, 0).unwrap();
        let at = now.timestamp_millis() - DAY / 4;
        let of = |state: Value| Copy { id: "pool/backups/nas-photos".into(), used: 5 << 30, task: task(&row(state)).map(|t| t.1), ..Default::default() };
        let good = of(json!({ "state": "FINISHED", "datetime": { "$date": at }, "last_snapshot": "tank/photos@x" }));
        assert_eq!(good.about(now), (Went::Good, "Up to date", "Copy of tank/photos on nas.lan, 5 GB. Last copied today at 06:00".into()));
        let w = Warn::default();
        assert_eq!(good.watch("nas-2", now.timestamp_millis(), &w).unwrap().state, Is::Fine);
        assert_eq!(good.watch("nas-2", now.timestamp_millis() + 3 * DAY, &w).unwrap().title, "The Backup of photos Is 3 Days Old");
        let bad = of(json!({ "state": "ERROR", "datetime": { "$date": at }, "error": "Connection refused\nmore" }));
        assert!(bad.about(now).2.ends_with("It failed today at 06:00. Connection refused."));
        let told = bad.watch("nas-2", 0, &w).unwrap();
        assert_eq!((told.state, told.title.as_str(), told.text.as_str()), (Is::Bad, "The Backup of photos Failed", "tank/photos on nas.lan was not copied to nas-2. Connection refused."));
        assert_eq!(bad.watch("nas-2", 0, &Warn { backups: false, ..w }), None);
        let mut waits = row(json!({ "state": "PENDING" }));
        waits["job"] = json!({ "state": "RUNNING", "progress": { "percent": 41.7 } });
        let t = task(&waits).unwrap().1;
        assert_eq!((t.went, t.moved.percent, t.moved.text().as_str()), (Went::Running, Some(41), ""));
        let half = of(json!({ "state": "RUNNING", "progress": { "bytes_sent": 12u64 << 30, "bytes_total": 48u64 << 30 } }));
        assert_eq!(half.task.as_ref().unwrap().moved.percent, Some(25));
        assert!(half.about(now).2.ends_with("12 of 48 GB copied"), "{}", half.about(now).2);
    }

    #[test]
    fn a_stop_is_no_failure() {
        let of = || Copy { id: "pool/backups/nas-photos".into(), task: task(&row(json!({ "state": "ERROR", "datetime": { "$date": 7 }, "error": "x" }))).map(|t| t.1), ..Default::default() };
        let went = |c: Copy| c.task.unwrap().went;
        let marks = [stop_mark("nas-2", "pool/backups/nas-photos", 7), stop_mark("nas-2", "pool/backups/nas-music", 8)];
        let (mut a, mut b, mut c) = (of(), of(), of());
        a.mark_stopped("nas-2", &marks, false);
        assert_eq!(a.watch("nas-2", 8, &Warn::default()).unwrap().state, Is::Near);
        assert_eq!(a.about(Local::now()).1, "Stopped");
        // (one that failed at another time did fail)
        b.mark_stopped("nas-2", &marks[1..], false);
        c.mark_stopped("nas-2", &[], true);
        assert_eq!((went(b), went(c)), (Went::Bad, Went::Stopped));
    }
}
