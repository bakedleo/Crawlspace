//! The people and groups of all TrueNAS servers as one list. Each server has its own users and
//! groups; Crawlspace makes every change on all of them, with the same names and numbers.

use super::rights::{Level, Rights, Who, SMB_USERS};
use std::collections::BTreeMap;

/// Where the numbers of new people and groups start: far above those that TrueNAS gives, so that
/// nobody gets the number of somebody who was deleted and becomes the owner of their files.
pub const FIRST: i64 = 4000;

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

/// A number that no server has and that Crawlspace never gave: `last` is the last one it did.
pub fn next_number(all: &All, last: i64) -> i64 {
    let used = all.values().flat_map(|r| r.numbers.iter().copied()).filter(|n| (FIRST..60_000).contains(n)).max().unwrap_or(FIRST - 1);
    used.max(last).max(FIRST - 1) + 1
}

/// The name of a dataset, with its TrueNAS if there are several.
pub fn dataset_name(all: &All, address: &str, path: &str) -> String {
    let name = path.strip_prefix("/mnt/").unwrap_or(path);
    if all.len() > 1 { format!("{name} on {address}") } else { name.into() }
}

/// Why this can't be the name of a new person or group.
pub fn name_problem(all: &All, name: &str) -> Option<&'static str> {
    if all.is_empty() {
        return Some("No TrueNAS answers now.");
    }
    all.values().find_map(|r| super::rights::name_problem(r, name))
}

/// Whom the user can pick a level for in the datasets of all servers at once.
pub fn everyone(all: &All) -> Vec<String> {
    let mut names: Vec<String> = groups(all).into_iter().map(|g| g.name).collect();
    names.push(EVERY_SMB.into());
    names.push(EVERYBODY.into());
    names
}

pub const EVERY_SMB: &str = "Everybody Who Signs In by SMB";
pub const EVERYBODY: &str = "Everybody, Also Without Signing In";

/// The same levels by the numbers of one server. A group that it does not have is left out.
pub fn levels_on(r: &Rights, picked: &[(String, Level)]) -> Vec<(Who, Level)> {
    let who = |n: &str| match n {
        EVERY_SMB => Some(Who::Group(SMB_USERS)),
        EVERYBODY => Some(Who::Everybody),
        n => r.groups.iter().find(|g| g.name == n).map(|g| Who::Group(g.gid)),
    };
    picked.iter().filter_map(|(n, l)| Some((who(n)?, *l))).collect()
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
    fn a_number_is_never_given_twice() {
        let mut all = demo();
        assert_eq!(next_number(&all, 0), 4000);
        assert_eq!(next_number(&all, 4007), 4008);
        all.get_mut("truenas-2.home.arpa").unwrap().numbers.extend([4020, 65534, 90_000_001]);
        assert_eq!(next_number(&all, 4007), 4021);
    }

    #[test]
    fn levels_go_by_name() {
        let mut all = demo();
        let two = all.get_mut("truenas-2.home.arpa").unwrap();
        two.groups.retain(|g| g.name != "guests");
        two.groups[0].gid = 4005;
        let picked = [("family".to_string(), Level::Read), ("guests".to_string(), Level::Change), (EVERYBODY.to_string(), Level::None)];
        assert_eq!(levels_on(two, &picked), [(Who::Group(4005), Level::Read), (Who::Everybody, Level::None)]);
        assert_eq!(everyone(&all).len(), 4);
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
