//! The people and groups of all TrueNAS servers as one list. Each server has its own users and
//! groups; Crawlspace makes every change on all of them, with the same names and numbers.

use super::rights::{Level, Rights, Who, SMB_USERS};
use std::collections::BTreeMap;

/// Where the numbers of new people start, and with them those of their own groups: far above those that TrueNAS gives, so that
/// nobody gets the number of somebody who was deleted and becomes the owner of their files.
pub const FIRST: i64 = 4000;

/// Where those of new shared groups start, so that a number tells what it is for.
pub const FIRST_GROUP: i64 = 5000;

/// What there is on each server, by its address.
pub type All = BTreeMap<String, Rights>;

/// A person or a group, on all servers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Account {
    pub name: String,
    pub full_name: String,
    /// Signs in to SMB shares.
    pub smb: bool,
    /// Runs a TrueNAS itself. It is not made on the others.
    pub admin: bool,
    /// The number on each server that has it.
    pub on: BTreeMap<String, i64>,
    /// Its groups, or the people in it: on any of the servers.
    pub with: Vec<String>,
    /// The servers whose groups or people differ from that.
    pub less: Vec<String>,
    /// The connected servers that don't have it.
    pub missing: Vec<String>,
}

impl Account {
    /// Its number, if all servers agree on it.
    pub fn number(&self) -> Option<i64> {
        let mut all = self.on.values();
        let first = all.next().copied()?;
        all.all(|n| *n == first).then_some(first)
    }

    /// What is not the same everywhere.
    pub fn differs(&self) -> Option<String> {
        if self.admin {
            return None;
        }
        if self.number().is_none() {
            let all: Vec<String> = self.on.iter().map(|(a, n)| format!("{n} on {a}")).collect();
            return Some(format!("Its number differs: {}. Files belong to the number", all.join(", ")));
        }
        if !self.missing.is_empty() {
            return Some(format!("Missing on {}", self.missing.join(" and ")));
        }
        (!self.less.is_empty()).then(|| format!("Not the same on {}", self.less.join(" and ")))
    }
}

/// Why its number can't be the same on all servers. Users and groups have numbers of their own, so
/// only another user is in the way of a person, and only another group in the way of a group.
pub fn clash(all: &All, a: &Account, person: bool) -> Option<String> {
    if a.admin {
        return None;
    }
    let Some(number) = a.number() else { return a.differs() };
    a.missing.iter().find_map(|on| {
        let r = all.get(on)?;
        let whose = if person {
            r.members.iter().find(|m| m.uid == number).map(|m| format!("the user {}", m.name))
        } else {
            let own = r.members.iter().find(|m| m.gid == number).map(|m| format!("the own group of {}", m.name));
            r.groups.iter().find(|g| g.gid == number).map(|g| format!("the group {}", g.name)).or(own)
        };
        Some(format!("Missing on {on}, where its number {number} belongs to {}", whose?))
    })
}

fn collect(all: &All, of: impl Fn(&Rights) -> Vec<(Account, i64, Vec<String>)>) -> Vec<Account> {
    let mut found: BTreeMap<String, (Account, BTreeMap<String, Vec<String>>)> = BTreeMap::new();
    for (address, r) in all {
        for (a, number, mut with) in of(r) {
            with.sort();
            let (one, each) = found.entry(a.name.clone()).or_insert_with(|| (a.clone(), BTreeMap::new()));
            one.on.insert(address.clone(), number);
            // (whoever runs one of them is left alone on all)
            one.admin |= a.admin;
            one.smb |= a.smb;
            each.insert(address.clone(), with);
        }
    }
    let mut out: Vec<Account> = found
        .into_values()
        .map(|(mut a, each)| {
            a.with = each.values().flatten().cloned().collect();
            a.with.sort();
            a.with.dedup();
            a.less = each.iter().filter(|(_, w)| **w != a.with).map(|(n, _)| n.clone()).collect();
            a.missing = all.keys().filter(|n| !a.on.contains_key(*n)).cloned().collect();
            a
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

pub fn people(all: &All) -> Vec<Account> {
    collect(all, |r| {
        let names = |ids: &[i64]| r.groups.iter().filter(|g| ids.contains(&g.id)).map(|g| g.name.clone()).collect();
        r.members.iter().map(|m| (Account { name: m.name.clone(), full_name: m.full_name.clone(), smb: m.smb, admin: m.admin, ..Default::default() }, m.uid, names(&m.groups))).collect()
    })
}

pub fn groups(all: &All) -> Vec<Account> {
    collect(all, |r| {
        // (admins differ from server to server, so they don't make a group differ)
        let names = |id: i64| r.members.iter().filter(|m| !m.admin && m.groups.contains(&id)).map(|m| m.name.clone()).collect();
        r.groups.iter().map(|g| (Account { name: g.name.clone(), admin: g.admin, ..Default::default() }, g.gid, names(g.id))).collect()
    })
}

/// Which numbers Crawlspace gave, to people and to groups.
#[derive(Debug, Clone, Copy, Default)]
pub struct Given<'a> {
    pub last_person: i64,
    pub last_group: i64,
    /// Those of deleted ones that the user set free again.
    pub freed: &'a [i64],
}

fn is_taken(all: &All, n: i64) -> bool {
    all.values().any(|r| r.members.iter().any(|m| m.uid == n || m.gid == n) || r.groups.iter().any(|g| g.gid == n))
}

/// Whether an access list names it, also one that came with the drives of another TrueNAS.
fn is_named(all: &All, n: i64) -> bool {
    all.values().any(|r| r.numbers.contains(&n))
}

/// The number for a new person or group: the lowest that was set free and that nothing uses, or else one that no server
/// has and that was never given. People go on after the groups when their own are used up.
pub fn next_number(all: &All, given: Given, person: bool) -> i64 {
    if let Some(n) = given.freed.iter().copied().filter(|n| (*n < FIRST_GROUP) == person && !is_taken(all, *n) && !is_named(all, *n)).min() {
        return n;
    }
    let last = if person { given.last_person } else { given.last_group };
    let after = |from: i64, to: i64| {
        let used = all.values().flat_map(|r| r.numbers.iter().copied()).chain([last]).filter(|n| (from..to).contains(n)).max();
        used.map_or(from, |n| n + 1)
    };
    let n = if person { after(FIRST, FIRST_GROUP) } else { FIRST_GROUP };
    if n < FIRST_GROUP { n } else { after(FIRST_GROUP, 60_000) }
}

/// The numbers that nobody has any more and that are kept back.
pub fn gone(all: &All, given: Given) -> Vec<i64> {
    let mut out: Vec<i64> = (FIRST..=given.last_person).chain(FIRST_GROUP..=given.last_group).filter(|n| !given.freed.contains(n) && !is_taken(all, *n)).collect();
    out.sort();
    out.dedup();
    out
}

/// How many files belong to a user or group with a number, in one dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    pub number: i64,
    /// Such as tank/photos.
    pub dataset: String,
    pub files: i64,
}

/// What still names a number: files, by server, and access lists.
pub fn still_there(all: &All, files: &BTreeMap<String, Vec<Files>>, number: i64) -> Option<String> {
    let mut parts = vec![];
    for (on, found) in files {
        // (a person and the group of the same number have the same files)
        let mut each: BTreeMap<&str, i64> = BTreeMap::new();
        for f in found.iter().filter(|f| f.number == number && f.files > 0) {
            let n = each.entry(&f.dataset).or_default();
            *n = f.files.max(*n);
        }
        parts.extend(each.into_iter().map(|(d, n)| format!("{n} files in {}", dataset_name(all, on, d))));
    }
    for (on, r) in all {
        let named = |a: &super::rights::Acl| a.uid == Some(number) || a.gid == Some(number) || a.acl.iter().flatten().any(|e| e["id"].as_i64() == Some(number));
        parts.extend(r.acls.iter().filter(|(_, a)| named(a)).map(|(p, _)| format!("the permissions of {}", dataset_name(all, on, p))));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The name of a dataset, with its TrueNAS if there are several.
pub fn dataset_name(all: &All, address: &str, path: &str) -> String {
    let name = path.strip_prefix("/mnt/").unwrap_or(path);
    if all.len() > 1 { format!("{name} on {address}") } else { name.into() }
}

/// The last part of its name, with more of it where another dataset has the same.
pub fn short_name(all: &All, address: &str, path: &str) -> String {
    let last = |p: &str| p.rsplit('/').next().unwrap_or_default().to_string();
    let name = last(path);
    let same: Vec<(&String, &String)> = all.iter().flat_map(|(a, r)| r.acls.keys().map(move |p| (a, p))).filter(|(_, p)| last(p) == name).collect();
    let place = address.split('.').next().unwrap_or(address);
    match same.iter().filter(|(a, _)| *a == address).count() {
        0 | 1 if same.len() < 2 => name,
        0 | 1 => format!("{name} on {place}"),
        _ => format!("{} on {place}", path.strip_prefix("/mnt/").unwrap_or(path)),
    }
}

/// "a, b and c". More than four are counted: "a, b, c and 7 more".
pub fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] if names.len() < 5 => format!("{} and {last}", first.join(", ")),
        _ => format!("{} and {} more", names[..3].join(", "), names.len() - 3),
    }
}

/// A warning about the datasets that nobody can open after a reset, out of so many. Empty for none.
pub fn nobody(closed: &[&str], total: usize) -> String {
    let names = match closed {
        [] => return String::new(),
        _ if closed.len() == total => (if total == 1 { "it" } else { "them" }).to_string(),
        // (all of them, as each has to be looked at)
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    format!("Nobody can open {names} from Windows then. Press Add to let somebody in.")
}

/// Who may do what, such as "family can change it, guests can read it". Empty for nobody.
pub fn who_can(who: &[(String, Level)]) -> String {
    who_can_open(who, "it")
}

/// The same about several datasets, with "them" for `what`.
pub fn who_can_open(who: &[(String, Level)], what: &str) -> String {
    let named = |n: &String| match n.as_str() {
        EVERY_SMB => "everybody who signs in".to_string(),
        EVERYBODY => "everybody".into(),
        _ => n.clone(),
    };
    let part = |l: Level, can: &str| {
        let all: Vec<String> = who.iter().filter(|w| w.1 == l).map(|w| named(&w.0)).collect();
        (!all.is_empty()).then(|| format!("{} can {can} {what}", listed(&all)))
    };
    [part(Level::Change, "change"), part(Level::Read, "read")].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// What a person or a group may do in one dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub on: String,
    pub path: String,
    /// By an entry of its own.
    pub own: Level,
    /// The group that gives a person more than that, and how much.
    pub by: Option<(String, Level)>,
    /// It can only be changed in TrueNAS.
    pub fixed: bool,
}

/// All datasets, with what this person or group may do there. `with` are the groups of the person.
/// `own` says what was picked for a dataset meanwhile.
pub fn opens(all: &All, a: &Account, person: bool, with: &[String], own: impl Fn(&str, &str) -> Option<Level>) -> Vec<Open> {
    let mut out = vec![];
    for (on, r) in all {
        let who = a.on.get(on).map(|n| if person { Who::Person(*n) } else { Who::Group(*n) });
        for (path, acl) in &r.acls {
            let level = own(on, path).unwrap_or_else(|| who.map_or(Level::None, |w| acl.level(w)));
            let mut by: Option<(String, Level)> = None;
            if person && who.is_some() {
                let groups = r.groups.iter().filter(|g| with.contains(&g.name)).map(|g| (Who::Group(g.gid), g.name.as_str()));
                let every = [(Who::Group(SMB_USERS), EVERY_SMB)].into_iter().filter(|_| a.smb).chain([(Who::Everybody, EVERYBODY)]);
                for (w, name) in groups.chain(every) {
                    let l = acl.level(w);
                    if l > level && by.as_ref().is_none_or(|b| l > b.1) {
                        by = Some((name.into(), l));
                    }
                }
            }
            out.push(Open { on: on.clone(), path: path.clone(), own: level, by, fixed: acl.problem().is_some() });
        }
    }
    out
}

/// The same in one line: "Can change audio and videos, and read archive".
pub fn can_open(all: &All, a: &Account, person: bool) -> String {
    let rows = opens(all, a, person, &a.with, |_, _| None);
    let names = |l: Level| -> Vec<String> { rows.iter().filter(|o| o.by.as_ref().map_or(o.own, |b| b.1) == l).map(|o| short_name(all, &o.on, &o.path)).collect() };
    let (change, read) = (names(Level::Change), names(Level::Read));
    match (change.is_empty(), read.is_empty()) {
        (true, true) => "Can\u{2019}t open anything yet".into(),
        (false, true) => format!("Can change {}", listed(&change)),
        (true, false) => format!("Can read {}", listed(&read)),
        _ => format!("Can change {}, and read {}", listed(&change), listed(&read)),
    }
}

/// Why this can't be the name of a new person or group.
pub fn name_problem(all: &All, name: &str) -> Option<&'static str> {
    if all.is_empty() {
        return Some("No TrueNAS answers now. Settings > Connections says why.");
    }
    all.values().find_map(|r| super::rights::name_problem(r, name))
}

pub const EVERY_SMB: &str = "Everybody Who Signs In by SMB";
pub const EVERYBODY: &str = "Everybody, Also Without Signing In";

/// How a person gets further than by the level picked for it: the group, and what that may do.
pub fn through(p: &Account, picked: &[(String, Level)]) -> Option<(String, Level)> {
    let own = picked.iter().find(|(n, _)| *n == p.name)?.1;
    let is_in = |n: &str| n == EVERYBODY || n == EVERY_SMB && p.smb || p.with.iter().any(|g| g == n);
    let best = picked.iter().filter(|(n, l)| *l > own && is_in(n)).fold(None, |a: Option<&(String, Level)>, b| if a.is_some_and(|a| a.1 >= b.1) { a } else { Some(b) });
    best.cloned()
}

/// Made-up servers for `--demo` and for pictures: the second one lacks something.
pub fn demo() -> All {
    let one = super::rights::demo();
    let mut two = one.clone();
    two.members.retain(|m| m.name != "media" && m.name != "sam");
    two.acls = [("/mnt/tank/backup".to_string(), one.acls["/mnt/tank/apps"].clone())].into();
    two.servers.clear();
    [("truenas.home.arpa".to_string(), one), ("truenas-2.home.arpa".to_string(), two)].into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_list_of_all_servers() {
        let all = demo();
        let p = people(&all);
        assert_eq!(p.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["admin", "alex", "media", "sam"]);
        let find = |all: &[Account], n: &str| all.iter().find(|p| p.name == n).unwrap().clone();
        assert_eq!((find(&p, "alex").differs(), find(&p, "alex").number(), find(&p, "alex").with), (None, Some(3101), vec!["family".to_string()]));
        assert_eq!(find(&p, "sam").differs().unwrap(), "Missing on truenas-2.home.arpa");
        // an admin is nobody's business
        assert_eq!(find(&p, "admin").differs(), None);
        let g = groups(&all);
        assert_eq!((find(&g, "family").with, find(&g, "family").differs().unwrap()), (vec!["alex".into(), "media".into()], "Not the same on truenas-2.home.arpa".to_string()));
    }

    #[test]
    fn numbers_that_differ_are_shown() {
        let mut all = demo();
        all.get_mut("truenas-2.home.arpa").unwrap().members.iter_mut().find(|m| m.name == "alex").unwrap().uid = 3000;
        let alex = people(&all).into_iter().find(|p| p.name == "alex").unwrap();
        assert_eq!(alex.number(), None);
        assert_eq!(clash(&all, &alex, true), alex.differs());
        assert!(alex.differs().unwrap().starts_with("Its number differs: 3000 on truenas-2.home.arpa, 3101 on truenas.home.arpa."));
    }

    #[test]
    fn a_number_that_is_taken_there() {
        let mut all = demo();
        let sam = people(&all).into_iter().find(|p| p.name == "sam").unwrap();
        assert_eq!(clash(&all, &sam, true), None);
        let two = all.get_mut("truenas-2.home.arpa").unwrap();
        two.members.iter_mut().find(|m| m.name == "alex").unwrap().uid = sam.number().unwrap();
        assert!(clash(&all, &sam, true).unwrap().ends_with("belongs to the user alex"));
        // the group with that number is another matter
        two_is_free(all);
    }

    fn two_is_free(mut all: All) {
        let sam = people(&all).into_iter().find(|p| p.name == "sam").unwrap();
        let two = all.get_mut("truenas-2.home.arpa").unwrap();
        two.members.iter_mut().find(|m| m.name == "alex").unwrap().uid = 3101;
        two.groups[0].gid = sam.number().unwrap();
        assert_eq!(clash(&all, &sam, true), None);
    }

    #[test]
    fn a_number_is_given_again_only_when_it_is_free() {
        let mut all = demo();
        let next = |all: &All, p, g| {
            let given = Given { last_person: p, last_group: g, freed: &[] };
            (next_number(all, given, true), next_number(all, given, false))
        };
        assert_eq!(next(&all, 0, 0), (4000, 5000));
        assert_eq!(next(&all, 4007, 5002), (4008, 5003));
        all.get_mut("truenas-2.home.arpa").unwrap().numbers.extend([4020, 65534, 90_000_001]);
        assert_eq!(next(&all, 4007, 0), (4021, 5000));
        // all are used up, so people go on after the groups
        all.get_mut("truenas-2.home.arpa").unwrap().numbers.extend([4999, 5001]);
        assert_eq!(next(&all, 4007, 0), (5002, 5002));

        let mut all = demo();
        all.get_mut("truenas-2.home.arpa").unwrap().members[0].uid = 4002;
        let given = |freed| Given { last_person: 4003, last_group: 5000, freed };
        assert_eq!(gone(&all, given(&[])), [4000, 4001, 4003, 5000]);
        assert_eq!(gone(&all, given(&[4001, 5000])), [4000, 4003]);
        let free = given(&[4002, 4003, 4001, 5000]);
        assert_eq!((next_number(&all, free, true), next_number(&all, free, false)), (4001, 5000));
        assert_eq!(next_number(&all, given(&[4002]), true), 4004);
        // drives of another TrueNAS bring access for a number that was free
        all.get_mut("truenas-2.home.arpa").unwrap().numbers.push(4001);
        assert_eq!(next_number(&all, free, true), 4003);
    }

    #[test]
    fn what_still_has_a_number() {
        let mut all = demo();
        let f = |number, dataset: &str, files| Files { number, dataset: dataset.into(), files };
        let files: BTreeMap<_, _> = [("truenas.home.arpa".to_string(), vec![f(4000, "tank/photos", 12), f(4000, "tank/photos", 9), f(4001, "tank/photos", 0)])].into();
        assert_eq!(still_there(&all, &files, 4000).unwrap(), "12 files in tank/photos on truenas.home.arpa");
        assert_eq!(still_there(&all, &files, 4001), None);
        all.get_mut("truenas-2.home.arpa").unwrap().acls.values_mut().next().unwrap().uid = Some(4001);
        assert_eq!(still_there(&all, &files, 4001).unwrap(), "the permissions of tank/backup on truenas-2.home.arpa");
    }

    #[test]
    fn what_each_can_open() {
        let mut all = demo();
        let find = |all: &All, n: &str| people(all).into_iter().chain(groups(all)).find(|p| p.name == n).unwrap();
        assert_eq!(can_open(&all, &find(&all, "alex"), true), "Can change audio, photos and videos");
        assert_eq!(can_open(&all, &find(&all, "sam"), true), "Can read videos");
        assert_eq!(can_open(&all, &find(&all, "guests"), false), "Can read videos");
        // its own entry, and one that is only picked yet
        let path = "/mnt/tank/archive";
        let a = all.get_mut("truenas.home.arpa").unwrap().acls.get_mut(path).unwrap();
        a.acl = Some(a.with(&[(Who::Person(3101), Level::Read)]));
        let alex = find(&all, "alex");
        assert_eq!(can_open(&all, &alex, true), "Can change audio, photos and videos, and read archive");
        let rows = opens(&all, &alex, true, &["family".to_string()], |_, p| (p == "/mnt/tank/photos").then_some(Level::Read));
        let row = |p: &str| rows.iter().find(|o| o.path == p).unwrap();
        assert_eq!((row(path).own, row(path).by.clone()), (Level::Read, None));
        let photos = row("/mnt/tank/photos");
        assert_eq!((photos.own, photos.by.clone()), (Level::Read, Some(("family".into(), Level::Change))));
        // out of the group again
        assert!(opens(&all, &alex, true, &[], |_, _| None).iter().all(|o| o.by.is_none()));
        // the same name on both
        let copy = all["truenas.home.arpa"].acls["/mnt/tank/audio"].clone();
        all.get_mut("truenas-2.home.arpa").unwrap().acls.insert("/mnt/tank/audio".into(), copy);
        assert_eq!(short_name(&all, "truenas-2.home.arpa", "/mnt/tank/audio"), "audio on truenas-2");
    }

    #[test]
    fn who_can_do_what() {
        let who = |all: &[(&str, Level)]| who_can(&all.iter().map(|(n, l)| (n.to_string(), *l)).collect::<Vec<_>>());
        assert_eq!(who(&[("a", Level::Read), ("b", Level::Change), ("c", Level::Change), (EVERYBODY, Level::Read), ("d", Level::None)]), "b and c can change it, a and everybody can read it");
        assert_eq!(who(&[]), "");
        assert_eq!(listed(&["a", "b", "c", "d", "e"].map(String::from)), "a, b, c and 2 more");
        assert_eq!((nobody(&[], 3), nobody(&["a"], 1)), (String::new(), "Nobody can open it from Windows then. Press Add to let somebody in.".into()));
        assert!(nobody(&["a", "b"], 2).starts_with("Nobody can open them from") && nobody(&["a", "b", "c"], 9).starts_with("Nobody can open a, b and c from"));
    }

    #[test]
    fn a_group_adds_to_what_a_person_may() {
        let all = demo();
        let alex = people(&all).into_iter().find(|p| p.name == "alex").unwrap();
        let picked = |own, family, smb| [("alex", own), ("family", family), ("guests", Level::Change), (EVERY_SMB, smb), (EVERYBODY, Level::None)].map(|(n, l)| (n.to_string(), l));
        assert_eq!(through(&alex, &picked(Level::None, Level::Read, Level::None)), Some(("family".into(), Level::Read)));
        assert_eq!(through(&alex, &picked(Level::None, Level::Read, Level::Change)), Some((EVERY_SMB.into(), Level::Change)));
        assert_eq!(through(&alex, &picked(Level::Change, Level::Change, Level::Read)), None);
    }

    #[test]
    fn names_are_checked_everywhere() {
        let mut all = demo();
        assert_eq!(name_problem(&all, "kim"), None);
        all.get_mut("truenas-2.home.arpa").unwrap().groups[1].name = "kim".into();
        assert!(name_problem(&all, "kim").is_some());
        assert!(name_problem(&All::new(), "kim").is_some());
    }
}
