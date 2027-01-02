//! What Crawlspace keeps an eye on: space on pools and drives, and shares that servers should have
//! mounted. Each problem is told once, when it begins.

use super::machines::size;
use super::ubuntu::{Mount, MountState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A pool of a TrueNAS, a drive of a server or a storage of Proxmox.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Space {
    /// The pool, the storage, or the folder where the drive is mounted.
    pub name: String,
    pub used: u64,
    pub total: u64,
}

impl Space {
    pub fn percent(&self) -> u32 {
        if self.total == 0 { 0 } else { (self.used as f64 * 100.0 / self.total as f64).floor() as u32 }
    }

    pub fn free(&self) -> String {
        size(self.total.saturating_sub(self.used))
    }
}

/// What Windows tells about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Notify {
    #[default]
    Problems,
    /// And work that is done.
    All,
    Nothing,
}

pub const NOTIFY: [(Notify, &str); 3] = [(Notify::Problems, "Problems Only"), (Notify::All, "Problems and Finished Work"), (Notify::Nothing, "Nothing")];

/// What the user wants to be warned about. The pages show every problem, whatever Windows tells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Warn {
    /// In percent.
    pub limit: u32,
    pub about: Notify,
    /// Nothing but critical problems while a program fills the screen.
    pub quiet: bool,
}

impl Default for Warn {
    fn default() -> Warn {
        Warn { limit: 80, about: Notify::Problems, quiet: true }
    }
}

pub const LIMITS: [u32; 5] = [70, 80, 85, 90, 95];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Fine,
    /// Just below the limit: not worth a warning, and not over yet.
    Near,
    Bad,
}

/// Where it can be solved.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    Nowhere,
    /// A TrueNAS, by its address.
    Nas(String),
    /// A machine, as "whole/number".
    Machine(String),
    /// A copy on a TrueNAS, by its key.
    Copy(String),
    /// The backup of a machine, as "connection/number".
    Backup(String),
    /// The page of an app: its machine, whether it is a container, and its id.
    App(String, bool, String),
    Connections,
}

/// One thing that is watched, as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The same for the same thing at any time.
    pub key: String,
    pub state: State,
    /// What is wrong, as the beginning of a sentence without the place.
    pub title: String,
    /// The TrueNAS, the server or the host.
    pub on: String,
    /// More about it, and what to do.
    pub text: String,
    pub place: Place,
    /// A button that solves it, or "".
    pub action: &'static str,
    /// How bad it is, to know whether it got worse since somebody dismissed it.
    pub marks: Marks,
}

/// What is wrong, each with a number that is higher the worse it is.
pub type Marks = BTreeMap<String, u64>;

pub fn mark(what: &str) -> Marks {
    [(what.to_string(), 1)].into()
}

/// A warning that the user wants to hear no more of, as it was then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Dismissed {
    /// That of the item.
    pub key: String,
    /// In seconds.
    pub at: i64,
    pub marks: Marks,
}

/// Whether more is wrong now. A pool counts each percent only near its end.
fn worse(key: &str, now: &Marks, was: &Marks) -> bool {
    let space = key.starts_with("space ");
    now.iter().any(|(k, n)| {
        let old = was.get(k).copied().unwrap_or(0);
        if space && *n < 95 { *n >= old + 5 } else { *n > old }
    })
}

/// Takes those off the list that are over or got worse, and gives the keys of the worse ones: they
/// are to be told again.
pub fn stay_dismissed(all: &mut Vec<Dismissed>, now: &[Item]) -> Vec<String> {
    let mut back = vec![];
    all.retain_mut(|d| {
        let Some(i) = now.iter().find(|i| i.key == d.key) else { return true };
        match i.state {
            State::Fine => false,
            State::Near => true,
            State::Bad if worse(&d.key, &i.marks, &d.marks) => {
                back.push(d.key.clone());
                false
            }
            State::Bad => {
                // (better for now: what comes on top of that is new. A pool goes up and down a little)
                let little = |k: &str, n: u64| d.key.starts_with("space ") && d.marks.get(k).is_some_and(|old| n + 3 > *old);
                if !i.marks.iter().any(|(k, n)| little(k, *n)) {
                    d.marks = i.marks.clone();
                }
                true
            }
        }
    });
    back
}

/// What was dismissed as an alert of a TrueNAS is dismissed here, too, once for each alert. `taken`
/// are those that were looked at before, as "TrueNAS id".
pub fn take_dismissed(all: &mut Vec<Dismissed>, taken: &mut Vec<String>, on: &str, h: &super::health::Health, now: &[Item], at: i64) {
    let alerts: Vec<(String, Vec<String>)> = h.dismissed_as(on).into_iter().map(|(id, keys)| (format!("{on} {id}"), keys)).collect();
    taken.retain(|t| t.split(' ').next() != Some(on) || alerts.iter().any(|a| a.0 == *t));
    for (id, keys) in alerts {
        if taken.contains(&id) {
            continue;
        }
        for i in now.iter().filter(|i| i.state == State::Bad && keys.contains(&i.key)) {
            if !all.iter().any(|d| d.key == i.key) {
                all.push(Dismissed { key: i.key.clone(), at, marks: i.marks.clone() });
            }
        }
        taken.push(id);
    }
}

impl Item {
    pub fn at(self, place: Place) -> Item {
        Item { place, ..self }
    }

    /// Files can be lost, or nothing on it works: told also while a program fills the screen.
    pub fn is_critical(&self) -> bool {
        ["drive ", "pool ", "files ", "host "].iter().any(|k| self.key.starts_with(k)) || self.marks.get("percent") > Some(&97)
    }
}

/// Where a space is, for the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pool,
    Drive,
    Storage,
}

/// `on` is the TrueNAS, the server or the host, by the name that the user knows.
pub fn space(kind: Kind, on: &str, s: &Space, w: &Warn) -> Option<Item> {
    if s.total == 0 {
        return None;
    }
    let p = s.percent();
    // (without the gap, one file more or less would warn again and again)
    let state = if p >= w.limit { State::Bad } else if p + 3 > w.limit { State::Near } else { State::Fine };
    let (title, text) = match kind {
        Kind::Pool => (format!("Pool {} is {p}% full, {} are free", s.name, s.free()), "Delete files or old snapshots, or make the pool larger on the web page of the TrueNAS."),
        Kind::Drive if s.name == "/" => (format!("The disk is {p}% full, {} are free", s.free()), "Delete files there, or make the disk larger."),
        Kind::Drive => (format!("The disk at {} is {p}% full, {} are free", s.name, s.free()), "Delete files there, or make the disk larger."),
        Kind::Storage => (format!("Storage {} is {p}% full, {} are free", s.name, s.free()), "When it is full, its virtual machines stop. Move or delete disks in Proxmox."),
    };
    let action = if kind == Kind::Drive && s.name == "/" { "Make Larger" } else { "" };
    Some(Item { key: format!("space {on} {}", s.name), state, title, on: on.into(), text: text.into(), place: Place::Nowhere, action, marks: [("percent".to_string(), p as u64)].into() })
}

/// The shares of a server.
pub fn share(on: &str, m: &Mount) -> Option<Item> {
    if m.by_hand {
        return None;
    }
    let at = m.target.replace(r"\040", " ");
    let from = m.source.replace(r"\040", " ");
    let (state, what, text) = match m.state {
        MountState::Mounted => (State::Fine, "", String::new()),
        MountState::NotMounted => (State::Bad, "is not mounted", format!("It should show {from}.")),
        MountState::NoAnswer => (State::Bad, "does not answer", format!("It shows {from}. Check that the NAS is on and still lets this server in.")),
    };
    Some(Item { key: format!("share {on} {at}"), state, title: format!("{at} {what}"), on: on.into(), text, place: Place::Nowhere, action: if m.state == MountState::NotMounted { "Mount" } else { "" }, marks: mark(if m.state == MountState::NoAnswer { "no answer" } else { "not mounted" }) })
}

/// What a TrueNAS says about its drives and pools. One item for each kind of problem that it could
/// have, as what is fine has to be known, too: `told` are the keys of earlier warnings.
pub fn health(on: &str, h: &super::health::Health, told: &[String]) -> Vec<Item> {
    let mut all: Vec<Item> = h.problems(on).into_iter().map(|(key, title, text, marks)| Item { key, state: State::Bad, title, on: on.into(), text: full(&text), place: Place::Nowhere, action: "", marks }).collect();
    let ours = |k: &&String| ["drive ", "pool ", "files ", "alert "].iter().any(|p| k.strip_prefix(p).is_some_and(|r| r.strip_prefix(on).is_some_and(|r| r.starts_with(' '))));
    let over: Vec<Item> = told.iter().filter(ours).filter(|k| !all.iter().any(|i| i.key == **k)).map(|k| fine(k)).collect();
    all.extend(over);
    all
}

fn fine(key: &str) -> Item {
    Item { key: key.into(), state: State::Fine, title: String::new(), on: String::new(), text: String::new(), place: Place::Nowhere, action: "", marks: mark("bad") }
}

/// In the middle of a sentence. A name or an abbreviation stays as it is.
fn lower(t: &str) -> String {
    let mut c = t.chars();
    match (c.next(), c.clone().next()) {
        (Some(a), Some(b)) if a.is_uppercase() && (b.is_lowercase() || b == ' ') => a.to_lowercase().chain(c).collect(),
        _ => t.into(),
    }
}

fn full(t: &str) -> String {
    if t.ends_with(['.', '!', '?']) { t.into() } else { format!("{t}.") }
}

/// A Proxmox host. `why`: it does not answer, or the rest of its cluster says that it is off.
pub fn host(name: &str, why: Option<&str>) -> Option<Item> {
    Some(Item { title: "The host does not answer".into(), on: name.into(), text: why.map(full).unwrap_or_default(), state: if why.is_some() { State::Bad } else { State::Fine }, ..fine(&format!("host {name}")) })
}

/// The apps of a server.
pub fn apps(on: &str, all: &[super::apps::App], told: &[String]) -> Vec<Item> {
    use super::apps::State as Now;
    let mut out: Vec<Item> = all
        .iter()
        .map(|a| {
            // (one that somebody removed and whose settings are left is no problem)
            if a.state == Now::Lost {
                let taken = a.why.starts_with("An upgrade");
                let action = if a.vanishes { "" } else { "Install Again" };
                return Item { state: if taken { State::Bad } else { State::Fine }, title: format!("{} is gone", a.name()), on: on.into(), text: full(&a.why), action, marks: mark("gone"), ..fine(&format!("app {on} {}", a.id)) };
            }
            let failed = a.state == Now::Failed || a.sick && a.state == Now::On;
            let title = match a.why.trim().trim_end_matches('.') {
                _ if a.state != Now::Failed => format!("{} runs, but its health check fails", a.name()),
                "" => format!("{} has stopped with an error", a.name()),
                why => format!("{} has stopped: {}", a.name(), lower(why)),
            };
            Item { state: if failed { State::Bad } else { State::Fine }, title, on: on.into(), action: "Restart", marks: mark(if a.state == Now::Failed { "failed" } else { "sick" }), ..fine(&format!("app {on} {}", a.id)) }
        })
        .collect();
    // (one that was removed fails no more)
    let gone: Vec<Item> = told.iter().filter(|k| k.strip_prefix("app ").is_some_and(|r| r.strip_prefix(on).is_some_and(|r| r.starts_with(' '))) && !out.iter().any(|i| i.key == **k)).map(|k| fine(k)).collect();
    out.extend(gone);
    out
}

/// Whether it has to be away at two looks: a server, a host or an app that restarts is no news.
pub fn needs_two(key: &str) -> bool {
    ["share ", "host ", "app "].iter().any(|p| key.starts_with(p))
}

/// Which of them to tell about now. `told` is what was told before, and `missing` which shares were
/// away the last time: a server or a NAS that restarts is no news.
pub fn news(told: &mut Vec<String>, missing: &mut Vec<String>, now: &[Item]) -> Vec<Item> {
    let mut out = vec![];
    for i in now {
        let known = told.contains(&i.key);
        match i.state {
            State::Bad if known => {}
            State::Bad if needs_two(&i.key) && !missing.contains(&i.key) => missing.push(i.key.clone()),
            State::Bad => {
                told.push(i.key.clone());
                out.push(i.clone());
            }
            State::Near => {}
            State::Fine => {
                told.retain(|k| *k != i.key);
                missing.retain(|k| *k != i.key);
            }
        }
    }
    out
}

/// One message for all of it: where, and what.
pub fn message(all: &[Item]) -> Option<(String, String)> {
    match all {
        [] => None,
        [one] => Some((one.on.clone(), format!("{}{}{}", full(&one.title), if one.text.is_empty() { "" } else { " " }, one.text))),
        more => Some((format!("{} Problems", more.len()), more.iter().map(|i| format!("{}: {}", i.on, i.title)).collect::<Vec<_>>().join("\n"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ubuntu::mounts;

    #[test]
    fn a_pool_is_told_once() {
        let (mut told, mut missing) = (vec![], vec![]);
        let w = Warn::default();
        let mut at = |used: u64, w: &Warn| {
            let now: Vec<Item> = space(Kind::Pool, "nas", &Space { name: "tank".into(), used: used << 30, total: 100 << 30 }, w).into_iter().collect();
            news(&mut told, &mut missing, &now).into_iter().map(|i| i.title).collect::<Vec<_>>()
        };
        assert!(at(79, &w).is_empty());
        assert_eq!(at(80, &w), ["Pool tank is 80% full, 20 GB are free"]);
        for used in [81, 85, 79, 78, 80] {
            assert!(at(used, &w).is_empty(), "{used}");
        }
        assert!(at(70, &w).is_empty());
        assert_eq!(at(82, &w).len(), 1);
        let one = space(Kind::Pool, "nas", &Space { name: "tank".into(), used: 90 << 30, total: 100 << 30 }, &w).unwrap();
        assert!(one.title.ends_with("10 GB are free") && !one.is_critical(), "{}", one.title);
    }

    #[test]
    fn a_share_is_told_when_it_stays_away() {
        let (mut told, mut missing) = (vec![], vec![]);
        let mut m = mounts("nas:/a /mnt/a nfs defaults 0 0\nnas:/b /mnt/b nfs noauto 0 0\nnas:/c /mnt/c nfs noauto,x-systemd.automount 0 0\n");
        assert_eq!(m.iter().map(|m| m.by_hand).collect::<Vec<_>>(), [false, true, false]);
        let mut now = |m: &[Mount]| {
            let all: Vec<Item> = m.iter().filter_map(|m| share("web", m)).collect();
            news(&mut told, &mut missing, &all).len()
        };
        assert_eq!((now(&m), now(&m), now(&m)), (0, 2, 0));
        m.iter_mut().for_each(|m| m.state = MountState::Mounted);
        assert_eq!(now(&m), 0);
        m.iter_mut().for_each(|m| m.state = MountState::NoAnswer);
        assert_eq!((now(&m), now(&m)), (0, 2));
    }

    #[test]
    fn hosts_apps_and_drives_are_told_and_end() {
        use crate::core::apps::{App, Kind as K, State as Now};
        let (mut told, mut missing) = (vec![], vec![]);
        let app = |state| App { kind: K::Service, id: "sonarr.service".into(), about: String::new(), state, boot: true, why: "The port is in use".into(), group: String::new(), vanishes: false, sick: false, ports: vec![] };
        let bad = apps("web", &[app(Now::Failed)], &told);
        assert!(news(&mut told, &mut missing, &bad).is_empty());
        let now = news(&mut told, &mut missing, &bad);
        assert_eq!((now[0].title.as_str(), now[0].on.as_str()), ("sonarr has stopped: the port is in use", "web"));
        let gone = apps("web", &[], &told);
        news(&mut told, &mut missing, &gone);
        assert!(told.is_empty() && missing.is_empty());
        // (a server whose name only begins the same is another one)
        assert!(apps("we", &[], &["app web x".into()]).is_empty());
        let h = crate::core::health::demo();
        let all = health("nas", &h, &told);
        assert_eq!(news(&mut told, &mut missing, &all).len(), 1);
        let all = health("nas", &Default::default(), &told);
        assert!(all.len() == 1 && news(&mut told, &mut missing, &all).is_empty() && told.is_empty());
        let off: Vec<Item> = host("attic", Some("It is off")).into_iter().collect();
        assert_eq!((news(&mut told, &mut missing, &off).len(), news(&mut told, &mut missing, &off).len()), (0, 1));
    }

    #[test]
    fn a_dismissed_one_comes_back_when_it_is_worse() {
        let w = Warn::default();
        let pool = |used: u64| vec![space(Kind::Pool, "nas", &Space { name: "tank".into(), used: used << 30, total: 100 << 30 }, &w).unwrap()];
        let of = |i: &Item| Dismissed { key: i.key.clone(), at: 1, marks: i.marks.clone() };
        // what came back after each look, and whether it is still dismissed at the end
        let run = |from: u64, then: &[u64]| {
            let mut all = vec![of(&pool(from)[0])];
            let back: Vec<bool> = then.iter().map(|n| !stay_dismissed(&mut all, &pool(*n)).is_empty()).collect();
            (back, all.len())
        };
        assert_eq!(run(98, &[98, 97, 98]), (vec![false; 3], 1));
        assert_eq!(run(98, &[99]), (vec![true], 0));
        assert_eq!(run(82, &[84, 78, 86]), (vec![false; 3], 1));
        assert_eq!(run(82, &[87]), (vec![true], 0));
        // (much was deleted, and then it filled up again)
        assert_eq!(run(98, &[90, 96]), (vec![false, true], 0));
        assert_eq!(run(98, &[50]), (vec![false], 0));

        let h = crate::core::health::demo();
        let was = health("nas", &h, &[]);
        let after = |change: fn(&mut crate::core::health::Health)| {
            let (mut h, mut all) = (h.clone(), vec![of(&was[0])]);
            change(&mut h);
            let now = health("nas", &h, &[was[0].key.clone()]);
            (stay_dismissed(&mut all, &now).len(), all.len())
        };
        assert_eq!(after(|_| {}), (0, 1));
        assert_eq!(after(|h| h.drives[3].errors += 1), (1, 0));
        assert_eq!(after(|h| h.drives[0].errors = 1), (1, 0));
        assert_eq!(after(|h| h.drives[3].status = "FAULTED".into()), (1, 0));
        assert_eq!(after(|h| h.pools[0].status = "DEGRADED".into()), (1, 0));
        assert_eq!(after(|h| h.drives[3].name = "sde".into()), (0, 1));
        assert_eq!(after(|h| h.drives[3].errors = 0), (0, 0));
        // (a TrueNAS that is not reached says nothing about it)
        assert!(stay_dismissed(&mut vec![of(&was[0])], &[]).is_empty());
    }

    #[test]
    fn an_alert_dismissed_on_the_truenas_counts_once() {
        let mut h = crate::core::health::demo();
        h.dismissed = vec![h.alerts.remove(0)];
        let now = health("nas", &h, &[]);
        let (mut all, mut taken) = (vec![], vec![]);
        take_dismissed(&mut all, &mut taken, "nas", &h, &now, 7);
        assert_eq!((all.len(), all[0].key.as_str(), &taken[..]), (1, "drive nas tank", &["nas 1".to_string()][..]));
        // it came back, as it is worse or as the user wants to see it: the same alert hides it no more
        all.clear();
        take_dismissed(&mut all, &mut taken, "nas", &h, &now, 8);
        assert!(all.is_empty());
        take_dismissed(&mut all, &mut taken, "nas", &Default::default(), &[], 9);
        assert!(taken.is_empty());
    }

    #[test]
    fn several_are_one_message() {
        let i = |n: &str| Item { state: State::Bad, title: n.into(), on: "web".into(), text: "X.".into(), ..fine(n) };
        assert_eq!(message(&[]), None);
        assert_eq!(message(&[i("A")]), Some(("web".into(), "A. X.".into())));
        assert_eq!(message(&[i("A"), i("B")]), Some(("2 Problems".into(), "web: A\nweb: B".into())));
    }
}
