//! Who may do what in the datasets of a TrueNAS: its access lists, of both kinds, read as three
//! levels for each person and group, and changed for one of them at a time.

use serde::Deserialize;
use serde_json::{json, Value};

/// The group that every user with SMB is in.
pub const SMB_USERS: i64 = 545;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    #[default]
    None,
    Read,
    Change,
}

impl Level {
    pub fn from_index(i: i32) -> Level {
        [Level::None, Level::Read, Level::Change][i.clamp(0, 2) as usize]
    }

    pub fn text(self) -> &'static str {
        ["no access", "may read", "may read and change"][self as usize]
    }
}

/// Whom an entry is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    /// By its number on the system (uid). What its groups may do comes on top.
    Person(i64),
    /// By its number on the system (gid).
    Group(i64),
    Everybody,
    /// Whom the servers are by NFS: one user and one group, by their numbers. TrueNAS then acts
    /// as these two alone. The other groups of the user do not count, whatever they may do.
    Servers(i64, i64),
}

/// The access list of a dataset, as TrueNAS sends it.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(default)]
pub struct Acl {
    /// NFS4, POSIX1E or DISABLED.
    pub acltype: String,
    pub uid: Option<i64>,
    pub gid: Option<i64>,
    pub acl: Option<Vec<Value>>,
}

fn level_of(perms: &Value) -> Level {
    match perms["BASIC"].as_str() {
        Some("FULL_CONTROL" | "MODIFY") => return Level::Change,
        Some("READ") => return Level::Read,
        Some(_) => return Level::None,
        None => {}
    }
    let on = |k: &str| perms[k] == true;
    if on("WRITE_DATA") || on("WRITE") {
        Level::Change
    } else if on("READ_DATA") || on("READ") {
        Level::Read
    } else {
        Level::None
    }
}

impl Acl {
    fn entries(&self) -> &[Value] {
        self.acl.as_deref().unwrap_or_default()
    }

    /// Why it can't be changed here.
    pub fn problem(&self) -> Option<&'static str> {
        match self.acltype.as_str() {
            "NFS4" | "POSIX1E" if self.entries().iter().any(|e| e["type"] == "DENY") => Some("Its permissions forbid something to somebody, so they are changed on the web page of the TrueNAS."),
            "NFS4" | "POSIX1E" => None,
            _ => Some("This dataset has no access list. Turn it on in TrueNAS: Edit the dataset, Advanced Options, ACL Type."),
        }
    }

    fn is_nfs4(&self) -> bool {
        self.acltype == "NFS4"
    }

    /// Whether an entry is about them.
    fn about(&self, e: &Value, who: Who) -> bool {
        let tag = e["tag"].as_str().unwrap_or_default();
        match who {
            Who::Everybody => tag == "everyone@" || tag == "OTHER",
            Who::Group(g) => tag == "GROUP" && e["id"].as_i64() == Some(g) || self.gid == Some(g) && (tag == "group@" || tag == "GROUP_OBJ"),
            // (whoever owns the dataset has an entry without a name)
            Who::Person(u) if self.uid == Some(u) && (tag == "owner@" || tag == "USER_OBJ") => true,
            Who::Person(u) => tag == "USER" && e["id"].as_i64() == Some(u),
            // (their own entry; of the older kind, the owner has no other)
            Who::Servers(u, _) if !self.is_nfs4() && self.uid == Some(u) => tag == "USER_OBJ",
            Who::Servers(u, _) => tag == "USER" && e["id"].as_i64() == Some(u),
        }
    }

    /// What the entries together let one user with one group do.
    fn servers(&self, uid: i64, gid: i64) -> Level {
        // (who may read a folder but not enter it sees the names in it, and "Permission denied" for
        // each of them; others are only for what is made in it later)
        let level = |e: &Value| if e["perms"]["EXECUTE"] == false { Level::None } else { level_of(&e["perms"]) };
        let of = |f: &dyn Fn(&Value) -> bool| self.entries().iter().filter(|e| e["default"] != true && e["flags"]["INHERIT_ONLY"] != true && f(e)).map(level).max();
        let own = |e: &Value| self.about(e, Who::Servers(uid, gid));
        let group = |e: &Value| self.about(e, Who::Group(gid));
        let all = |e: &Value| self.about(e, Who::Everybody);
        if self.is_nfs4() {
            return of(&|e| own(e) || group(e) || all(e) || e["tag"] == "owner@" && self.uid == Some(uid)).unwrap_or_default();
        }
        // the older kind: the first that fits counts, and the mask limits all but the owner
        let mask = of(&|e| e["tag"] == "MASK").unwrap_or(Level::Change);
        if self.uid == Some(uid) {
            return of(&own).unwrap_or_default();
        }
        of(&own).or_else(|| of(&group)).map(|l| l.min(mask)).or_else(|| of(&all)).unwrap_or_default()
    }

    pub fn level(&self, who: Who) -> Level {
        if let Who::Servers(u, g) = who {
            return self.servers(u, g);
        }
        self.entries().iter().filter(|e| e["default"] != true && self.about(e, who)).map(|e| level_of(&e["perms"])).max().unwrap_or_default()
    }

    /// The groups that have an entry of their own.
    pub fn groups(&self) -> Vec<i64> {
        let mut all: Vec<i64> = self.entries().iter().filter(|e| e["tag"] == "GROUP").filter_map(|e| e["id"].as_i64()).chain(self.gid.filter(|g| *g > 0)).collect();
        all.sort();
        all.dedup();
        all
    }

    /// The whole list with other levels for some. The rest of it stays. The servers get an entry
    /// of their own when the others leave them with less, or more, than was asked for.
    pub fn with(&self, new: &[(Who, Level)]) -> Vec<Value> {
        let (servers, others): (Vec<_>, Vec<_>) = new.iter().copied().partition(|(w, _)| matches!(w, Who::Servers(..)));
        let mut now = Acl { acl: Some(self.set(&others)), ..self.clone() };
        for (who, level) in servers {
            // (a person can be that user, too)
            let level = others.iter().filter(|(w, _)| matches!((w, who), (Who::Person(a), Who::Servers(b, _)) if *a == b)).map(|o| o.1).fold(level, Level::max);
            if now.level(who) != level {
                now.acl = Some(now.set(&[(who, level)]));
            }
        }
        now.acl.unwrap_or_default()
    }

    /// A new list in the place of this one, for a dataset that belongs to root: root, and these.
    pub fn fresh(&self, new: &[(Who, Level)]) -> Vec<Value> {
        let start = if self.is_nfs4() {
            ["owner@", "group@"].map(|t| json!({ "tag": t, "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null })).to_vec()
        } else {
            ["USER_OBJ", "GROUP_OBJ", "OTHER"].map(|t| (t, t != "OTHER")).map(|(t, on)| json!({ "tag": t, "default": false, "perms": { "READ": on, "WRITE": on, "EXECUTE": on }, "id": null })).to_vec()
        };
        Acl { acltype: self.acltype.clone(), uid: Some(0), gid: Some(0), acl: Some(start) }.with(new)
    }

    /// Whether the dataset belongs to this user or group.
    pub fn is_owner(&self, who: Who) -> bool {
        match who {
            Who::Person(u) => self.uid == Some(u),
            Who::Group(g) => self.gid == Some(g),
            _ => false,
        }
    }

    /// The people and groups with an entry by number that lets them at least read.
    fn known(&self) -> Vec<Who> {
        let one = |e: &Value| match (e["tag"].as_str()?, e["id"].as_i64()?) {
            _ if e["default"] == true || level_of(&e["perms"]) == Level::None => None,
            ("USER", n) => Some(Who::Person(n)),
            ("GROUP", n) => Some(Who::Group(n)),
            _ => None,
        };
        let mut all: Vec<Who> = self.entries().iter().filter_map(one).collect();
        all.extend(self.gid.filter(|g| *g > 0).map(Who::Group).filter(|w| self.level(*w) != Level::None));
        all.sort();
        all.dedup();
        all
    }

    /// Its list, in which whoever may use a dataset inside of this one can pass through this one.
    /// They see nothing of its files by that, and new files don't get it.
    pub fn passing(&self, inside: &[Acl]) -> Vec<Value> {
        let mut all = self.entries().to_vec();
        let mut whom: Vec<Who> = inside.iter().flat_map(Acl::known).filter(|w| self.level(*w) == Level::None).collect();
        whom.sort();
        whom.dedup();
        for who in whom {
            let (tag, id) = match who {
                Who::Person(n) => ("USER", n),
                Who::Group(n) => ("GROUP", n),
                _ => continue,
            };
            if self.entries().iter().any(|e| e["default"] != true && self.about(e, who)) {
                // (there is one for that already, or it is the group of the dataset)
                continue;
            }
            all.push(if self.is_nfs4() {
                json!({ "tag": tag, "type": "ALLOW", "perms": { "BASIC": "TRAVERSE" }, "flags": { "BASIC": "NOINHERIT" }, "id": id })
            } else {
                json!({ "tag": tag, "default": false, "perms": { "READ": false, "WRITE": false, "EXECUTE": true }, "id": id })
            });
        }
        if !self.is_nfs4() && all.len() > self.entries().len() {
            match all.iter_mut().find(|e| e["tag"] == "MASK" && e["default"] != true) {
                Some(m) => m["perms"]["EXECUTE"] = json!(true),
                None => {
                    let group = all.iter().find(|e| e["tag"] == "GROUP_OBJ" && e["default"] != true).map(|e| e["perms"].clone()).unwrap_or_default();
                    all.push(json!({ "tag": "MASK", "default": false, "perms": { "READ": group["READ"] == true, "WRITE": group["WRITE"] == true, "EXECUTE": true }, "id": null }));
                }
            }
        }
        all
    }

    /// The entry of a person counts alone, without what the groups may do: so it is in the older
    /// kind.
    pub fn alone(&self, uid: i64) -> bool {
        self.acltype == "POSIX1E" && self.entries().iter().any(|e| e["default"] != true && self.about(e, Who::Person(uid)))
    }

    /// The dataset has no list at all: that is turned off there.
    pub fn is_off(&self) -> bool {
        !["NFS4", "POSIX1E"].contains(&self.acltype.as_str())
    }

    fn set(&self, new: &[(Who, Level)]) -> Vec<Value> {
        // only what TrueNAS takes back: a name beside the number would be one too many
        let clean = |e: &Value| {
            let mut e = e.clone();
            if let Some(o) = e.as_object_mut() {
                o.retain(|k, _| ["tag", "type", "perms", "flags", "id", "default"].contains(&k.as_str()));
            }
            e
        };
        let mut all: Vec<Value> = self.entries().iter().map(clean).collect();
        if self.is_nfs4() {
            for (who, level) in new {
                let at = all.iter().position(|e| self.about(e, *who)).unwrap_or(all.len());
                let special = all.iter().any(|e| self.about(e, *who) && (e["tag"] == "group@" || e["tag"] == "owner@"));
                all.retain(|e| !self.about(e, *who));
                if *level == Level::None {
                    continue;
                }
                let (tag, id) = match who {
                    Who::Everybody => ("everyone@", Value::Null),
                    Who::Group(_) if special => ("group@", Value::Null),
                    Who::Group(g) => ("GROUP", json!(g)),
                    Who::Person(_) if special => ("owner@", Value::Null),
                    Who::Person(u) | Who::Servers(u, _) => ("USER", json!(u)),
                };
                let perms = if *level == Level::Change { "MODIFY" } else { "READ" };
                all.insert(at.min(all.len()), json!({ "tag": tag, "type": "ALLOW", "perms": { "BASIC": perms }, "flags": { "BASIC": "INHERIT" }, "id": id }));
            }
            return all;
        }
        // new files get the entries that are marked as default: there has to be a whole set of them
        if !all.iter().any(|e| e["default"] == true) {
            let mut more = all.clone();
            more.iter_mut().for_each(|e| e["default"] = json!(true));
            all.extend(more);
        }
        for (who, level) in new {
            let perms = json!({ "READ": *level != Level::None, "WRITE": *level == Level::Change, "EXECUTE": *level != Level::None });
            let owner = matches!(who, Who::Group(g) if self.gid == Some(*g)) || matches!(who, Who::Person(u) | Who::Servers(u, _) if self.uid == Some(*u));
            for default in [false, true] {
                let tag = match who {
                    Who::Everybody => "OTHER",
                    Who::Group(_) if owner => "GROUP_OBJ",
                    Who::Group(_) => "GROUP",
                    Who::Person(_) | Who::Servers(..) if owner => "USER_OBJ",
                    Who::Person(_) | Who::Servers(..) => "USER",
                };
                all.retain(|e| !(e["default"] == default && self.about(e, *who)));
                if !["GROUP", "USER"].contains(&tag) || *level != Level::None {
                    let id = match who {
                        Who::Group(n) | Who::Person(n) | Who::Servers(n, _) if !owner => json!(n),
                        _ => Value::Null,
                    };
                    all.push(json!({ "tag": tag, "default": default, "perms": perms, "id": id }));
                }
            }
        }
        // the mask limits all named ones, so it has to let through what any of them may
        for default in [false, true] {
            let named = |e: &&Value| e["default"] == default && ["USER", "GROUP", "GROUP_OBJ"].contains(&e["tag"].as_str().unwrap_or_default());
            let any = |k: &str| all.iter().filter(named).any(|e| e["perms"][k] == true);
            let mask = json!({ "tag": "MASK", "default": default, "perms": { "READ": any("READ"), "WRITE": any("WRITE"), "EXECUTE": any("EXECUTE") }, "id": null });
            let needed = all.iter().any(|e| e["default"] == default && (e["tag"] == "USER" || e["tag"] == "GROUP"));
            all.retain(|e| !(e["default"] == default && e["tag"] == "MASK"));
            if needed {
                all.push(mask);
            }
        }
        all
    }
}

/// A user of the NAS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Member {
    pub id: i64,
    /// Its number on the system.
    pub uid: i64,
    /// The number of the group that only it is in.
    pub gid: i64,
    pub name: String,
    pub full_name: String,
    /// Signs in to SMB shares.
    pub smb: bool,
    /// Runs the TrueNAS itself, so it is changed there.
    pub admin: bool,
    /// By the id of the group, not its number. All of them, also those that are not shown.
    pub groups: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Group {
    pub id: i64,
    pub gid: i64,
    pub name: String,
    /// Its people may run the TrueNAS itself.
    pub admin: bool,
}

/// Whom the servers are in a dataset that is shared by NFS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Servers {
    /// Of the dataset.
    pub path: String,
    /// The user of the TrueNAS that all of them are. None: each one is who it is on its server.
    pub user: Option<(String, i64, i64)>,
    /// Some of them may change files by the share, so they need that here as well.
    pub write: bool,
}

impl Servers {
    pub fn who(&self) -> Option<Who> {
        self.user.as_ref().map(|(_, u, g)| Who::Servers(*u, *g))
    }

    pub fn name(&self) -> String {
        format!("Servers by NFS ({})", self.user.as_ref().map_or("their own users", |u| &u.0))
    }

    /// What they need for what the share lets them do.
    pub fn need(&self) -> Level {
        if self.write { Level::Change } else { Level::Read }
    }
}

/// Everything about rights, read at once.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rights {
    pub members: Vec<Member>,
    /// The groups that somebody made.
    pub groups: Vec<Group>,
    /// By the path of the dataset.
    pub acls: std::collections::BTreeMap<String, Acl>,
    pub servers: Vec<Servers>,
    /// The numbers of all users and groups, and those that the access lists still name.
    pub numbers: Vec<i64>,
    /// Everybody that this TrueNAS knows, its own accounts too: users and groups by number. None
    /// if it did not say.
    pub known: Option<(Vec<i64>, Vec<i64>)>,
}

impl Rights {
    /// What still has access here though nobody has its number, such as after the drives came from
    /// another TrueNAS, in words.
    pub fn strangers(&self, path: &str) -> Option<String> {
        let (users, groups) = self.known.as_ref()?;
        let acl = self.acls.get(path)?;
        let missing = |who: &Who| match who {
            // (from there on, numbers belong to a directory on the network)
            Who::Person(n) => *n < 100_000_000 && !users.contains(n),
            Who::Group(n) => *n < 100_000_000 && !groups.contains(n),
            _ => false,
        };
        let mut all = acl.known();
        all.extend(acl.uid.map(Who::Person));
        all.retain(missing);
        all.sort();
        all.dedup();
        let names: Vec<String> = all.iter().filter_map(|w| match w { Who::Person(n) => Some(format!("user {n}")), Who::Group(n) => Some(format!("group {n}")), _ => None }).collect();
        let (last, first) = names.split_last()?;
        Some(if first.is_empty() { last.clone() } else { format!("{} and {last}", first.join(", ")) })
    }

    fn servers_of<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Servers> {
        self.servers.iter().filter(move |s| s.path == path)
    }

    /// Adds an NFS share: its path can be a folder in a dataset.
    pub fn add_servers(&mut self, share: &str, user: Option<(String, i64, i64)>, write: bool) {
        let Some(path) = self.acls.keys().filter(|p| share == *p || share.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('/'))).max_by_key(|p| p.len()).cloned() else { return };
        match self.servers.iter_mut().find(|s| s.path == path && s.user == user) {
            Some(s) => s.write |= write,
            None => self.servers.push(Servers { path, user, write }),
        }
    }

    /// The datasets whose servers are nobody that this TrueNAS knows: a new list can't give them
    /// anything.
    pub fn unknown_servers(&self, path: &str) -> bool {
        self.servers_of(path).any(|s| s.user.is_none())
    }

    /// Whom the user can pick a level for in a dataset. (Root may do everything anyway.)
    pub fn whom(&self, path: &str) -> Vec<(Who, String)> {
        let mut all: Vec<(Who, String)> = self.servers_of(path).filter_map(|s| Some((s.who().filter(|w| !matches!(w, Who::Servers(0, _)))?, s.name()))).collect();
        all.extend(self.members.iter().filter(|m| m.smb && !m.admin).map(|m| (Who::Person(m.uid), m.name.clone())));
        all.extend(self.groups.iter().map(|g| (Who::Group(g.gid), g.name.clone())));
        all.push((Who::Group(SMB_USERS), super::accounts::EVERY_SMB.into()));
        all.push((Who::Everybody, super::accounts::EVERYBODY.into()));
        all
    }

    /// What these levels would take away from servers, or what they don't have already.
    pub fn warning(&self, path: &str, picked: &[(Who, Level)]) -> Option<String> {
        let acl = self.acls.get(path)?;
        let less = |(w, l): &(Who, Level)| !matches!(w, Who::Servers(..)) && acl.level(*w) > *l;
        self.servers_of(path).find_map(|s| match (&s.user, s.who()) {
            (Some((name, ..)), Some(who)) => {
                let l = picked.iter().find(|(w, _)| *w == who)?.1;
                let (what, need) = if s.write { ("change files here", "Read and Change") } else { ("read files here", "Read Only") };
                (l < s.need()).then(|| format!("Servers {what} by NFS as {name}. Without {need}, the apps on them can't."))
            }
            _ => picked.iter().any(less).then(|| "Servers use this by NFS as their own users. With less access here, apps on them can stop working.".into()),
        })
    }

    /// The servers of a dataset that can't do what their NFS share lets them.
    pub fn short<'a>(&'a self, path: &'a str) -> Option<&'a Servers> {
        let acl = self.acls.get(path).filter(|a| a.problem().is_none())?;
        self.servers_of(path).find(|s| s.who().is_some_and(|w| !matches!(w, Who::Servers(0, _)) && acl.level(w) < s.need()))
    }

    /// One line about a dataset.
    pub fn summary(&self, path: &str) -> String {
        let Some(acl) = self.acls.get(path) else { return String::new() };
        if let Some(p) = acl.problem() {
            return p.into();
        }
        let all: Vec<String> = self
            .whom(path)
            .into_iter()
            .filter_map(|(w, n)| match (acl.level(w), w) {
                (Level::None, Who::Servers(..)) => Some(format!("{n} have no access")),
                (Level::None, _) => None,
                (l, _) => Some(format!("{n} {}", l.text())),
            })
            .collect();
        let text = if all.is_empty() { "Only its owner and admins".to_string() } else { all.join(", ") };
        match self.strangers(path) {
            Some(s) => format!("{text}. Also {s}, which nobody has here"),
            None => text,
        }
    }
}

/// What is wrong with the name for a new user or group.
pub fn name_problem(r: &Rights, name: &str) -> Option<&'static str> {
    let ok = !name.is_empty() && name.len() <= 32 && name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c));
    if !ok {
        return Some("Use small letters, digits, - and _ for the name, and start with a letter.");
    }
    let used = name.eq_ignore_ascii_case(super::nas::SERVERS) || r.groups.iter().any(|g| g.name.eq_ignore_ascii_case(name)) || r.members.iter().any(|m| m.name.eq_ignore_ascii_case(name));
    used.then_some("This name is taken already, by a person or a group.")
}

/// Made-up rights for `--demo` and for pictures.
pub fn demo() -> Rights {
    let group = |id, name: &str| Group { id, gid: 3000 + id, name: name.into(), admin: false };
    let member = |id, name: &str, smb, groups: &[i64]| Member { id, uid: 3100 + id, gid: 3100 + id, name: name.into(), full_name: String::new(), smb, admin: false, groups: groups.to_vec() };
    let base = Acl { acltype: "NFS4".into(), uid: Some(0), gid: Some(0), acl: Some(vec![json!({ "tag": "owner@", "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null })]) };
    let media = Some(("media".to_string(), 3102, 3102));
    let with = |new: &[(i64, Level)]| Acl { acl: Some(base.with(&new.iter().map(|(g, l)| (if *g == 0 { Who::Servers(3102, 3102) } else { Who::Group(3000 + g) }, *l)).collect::<Vec<_>>())), ..base.clone() };
    let acls = [("videos", with(&[(1, Level::Change), (2, Level::Read), (0, Level::Change)])), ("audio", with(&[(1, Level::Change)])), ("photos", with(&[(1, Level::Change)])), ("archive", with(&[(0, Level::Read)])), ("apps", with(&[]))];
    Rights {
        members: vec![Member { admin: true, ..member(4, "admin", false, &[]) }, member(1, "alex", true, &[1]), member(2, "media", false, &[1]), member(3, "sam", true, &[2])],
        groups: vec![group(1, "family"), group(2, "guests")],
        acls: acls.into_iter().map(|(n, a)| (format!("/mnt/tank/{n}"), a)).collect(),
        servers: [("videos", true), ("archive", false)].map(|(n, write)| Servers { path: format!("/mnt/tank/{n}"), user: media.clone(), write }).to_vec(),
        numbers: vec![3001, 3002, 3101, 3102, 3103, 3104],
        known: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_another_nas_are_nobody() {
        let mut r = demo();
        let path = "/mnt/tank/photos";
        assert_eq!(r.strangers(path), None);
        r.known = Some((vec![0, 3101, 3102, 3103, 3104], vec![0, 545, 3001, 3002]));
        assert_eq!(r.strangers(path), None);
        let a = r.acls.get_mut(path).unwrap();
        *a = Acl { uid: Some(1001), gid: Some(1002), acl: Some(a.with(&[(Who::Group(3000), Level::Read), (Who::Person(3000), Level::Change)])), ..a.clone() };
        assert_eq!(r.strangers(path).unwrap(), "user 1001, user 3000 and group 3000");
        assert!(r.summary(path).ends_with(". Also user 1001, user 3000 and group 3000, which nobody has here"), "{}", r.summary(path));
        // a reset leaves none of them
        let a = &r.acls[path];
        let clean = Acl { uid: Some(0), gid: Some(0), acl: Some(a.fresh(&[(Who::Group(3001), Level::Read)])), ..a.clone() };
        r.acls.insert(path.into(), clean);
        assert_eq!(r.strangers(path), None);
    }

    #[test]
    fn the_newer_kind() {
        let a: Acl = serde_json::from_value(json!({ "path": "/mnt/tank/x", "user": null, "uid": 0, "gid": 0, "acltype": "NFS4", "trivial": false, "acl": [
            { "tag": "owner@", "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null, "who": null },
            { "tag": "group@", "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null, "who": null },
            { "tag": "GROUP", "type": "ALLOW", "perms": { "BASIC": "MODIFY" }, "flags": { "BASIC": "INHERIT" }, "id": 545, "who": "builtin_users" },
            { "tag": "GROUP", "type": "ALLOW", "perms": { "READ_DATA": true, "WRITE_DATA": false }, "flags": {}, "id": 3001, "who": null }] }))
        .unwrap();
        assert_eq!((a.level(Who::Group(545)), a.level(Who::Group(3001)), a.level(Who::Group(3002)), a.level(Who::Everybody)), (Level::Change, Level::Read, Level::None, Level::None));
        let new = Acl { acl: Some(a.with(&[(Who::Group(545), Level::None), (Who::Group(3002), Level::Change), (Who::Group(3001), Level::Change)])), ..a.clone() };
        assert_eq!((new.level(Who::Group(545)), new.level(Who::Group(3001)), new.level(Who::Group(3002))), (Level::None, Level::Change, Level::Change));
        let list = new.acl.unwrap();
        assert_eq!(list.len(), 4);
        assert!(list.iter().all(|e| e.get("who").is_none()));
        assert_eq!(list[0]["perms"]["BASIC"], "FULL_CONTROL");
        // the group that owns it has its own entry
        let own = Acl { gid: Some(3009), ..a.clone() };
        assert_eq!(own.level(Who::Group(3009)), Level::Change);
        let less = own.with(&[(Who::Group(3009), Level::Read)]);
        assert!(less[1]["tag"] == "group@" && less[1]["perms"]["BASIC"] == "READ" && less.len() == 4);
        // nothing asked for, nothing changed
        assert_eq!(Acl { acl: Some(a.with(&[])), ..a.clone() }.level(Who::Group(3001)), Level::Read);
        let deny = Acl { acl: Some(vec![json!({ "tag": "everyone@", "type": "DENY", "perms": {} })]), ..a };
        assert!(deny.problem().is_some());
    }

    /// Everybody may list the folder but not enter it (drwxrwxr--): the servers get an entry.
    #[test]
    fn listing_alone_is_not_enough_for_servers() {
        let who = Who::Servers(3900, 3900);
        let new = json!({ "tag": "everyone@", "type": "ALLOW", "perms": { "READ_DATA": true, "WRITE_DATA": false, "EXECUTE": false }, "flags": { "FILE_INHERIT": true, "DIRECTORY_INHERIT": true, "INHERIT_ONLY": false }, "id": null });
        let old = |tag: &str, all: bool| json!({ "tag": tag, "default": false, "perms": { "READ": true, "WRITE": all, "EXECUTE": all }, "id": null });
        for (kind, list) in [("NFS4", vec![new]), ("POSIX1E", vec![old("USER_OBJ", true), old("GROUP_OBJ", true), old("OTHER", false)])] {
            let a = Acl { acltype: kind.into(), uid: Some(3000), gid: Some(3000), acl: Some(list) };
            assert_eq!((a.level(who), a.level(Who::Everybody)), (Level::None, Level::Read));
            let b = Acl { acl: Some(a.with(&[(who, Level::Read)])), ..a };
            assert_eq!(b.level(who), Level::Read);
            assert!(b.acl.unwrap().iter().any(|e| e["tag"] == "USER" && e["id"] == 3900));
        }
    }

    #[test]
    fn the_older_kind() {
        let e = |tag: &str, r, w, id: Value| json!({ "tag": tag, "default": false, "perms": { "READ": r, "WRITE": w, "EXECUTE": r }, "id": id });
        let a = Acl { acltype: "POSIX1E".into(), uid: Some(0), gid: Some(0), acl: Some(vec![e("USER_OBJ", true, true, Value::Null), e("GROUP_OBJ", true, false, Value::Null), e("OTHER", true, false, Value::Null)]) };
        assert_eq!((a.level(Who::Everybody), a.level(Who::Group(3001))), (Level::Read, Level::None));
        let new = Acl { acl: Some(a.with(&[(Who::Group(3001), Level::Change), (Who::Everybody, Level::None)])), ..a.clone() };
        assert_eq!((new.level(Who::Everybody), new.level(Who::Group(3001))), (Level::None, Level::Change));
        let list = new.acl.clone().unwrap();
        // both sets are whole, with a mask that lets the group write
        for default in [false, true] {
            let mut tags: Vec<&str> = list.iter().filter(|e| e["default"] == default).map(|e| e["tag"].as_str().unwrap()).collect();
            tags.sort();
            assert_eq!(tags, ["GROUP", "GROUP_OBJ", "MASK", "OTHER", "USER_OBJ"]);
            assert!(list.iter().any(|e| e["default"] == default && e["tag"] == "MASK" && e["perms"]["WRITE"] == true));
        }
        // the last named one gone: no mask
        let none = new.with(&[(Who::Group(3001), Level::None)]);
        assert!(!none.iter().any(|e| e["tag"] == "MASK" || e["tag"] == "GROUP") && none.len() == 6);
        assert!(Acl { acltype: "DISABLED".into(), ..Default::default() }.problem().is_some());
    }

    #[test]
    fn a_person_has_an_entry_of_their_own() {
        let alex = Who::Person(3101);
        for kind in ["NFS4", "POSIX1E"] {
            let empty = Acl { acltype: kind.into(), uid: Some(0), gid: Some(0), acl: Some(vec![]) };
            let with = |a: &Acl, l: &[(Who, Level)]| Acl { acl: Some(a.with(l)), ..a.clone() };
            let start = Acl { acl: Some(empty.fresh(&[(alex, Level::Read), (Who::Group(3101), Level::None)])), ..empty.clone() };
            assert_eq!((start.level(alex), start.level(Who::Person(3102)), start.level(Who::Everybody)), (Level::Read, Level::None, Level::None));
            assert!(start.entries().iter().any(|e| e["tag"] == "USER" && e["id"] == 3101));
            // a group is another matter, and only the older kind looks no further
            let more = with(&start, &[(Who::Group(3001), Level::Change)]);
            assert_eq!((more.level(alex), more.alone(3101)), (Level::Read, kind == "POSIX1E"));
            let none = with(&more, &[(alex, Level::None)]);
            assert_eq!((none.level(alex), none.alone(3101), none.level(Who::Group(3001))), (Level::None, false, Level::Change));
            // servers that are this person by NFS take nothing from them
            let both = with(&start, &[(alex, Level::Change), (Who::Servers(3101, 3101), Level::Read)]);
            assert_eq!(both.level(alex), Level::Change);
            // whoever owns the dataset has it by that, and loses it by that
            let own = Acl { uid: Some(3101), ..start.clone() };
            assert_eq!(own.level(alex), Level::Change);
            assert_eq!(with(&own, &[(alex, Level::Read)]).level(alex), Level::Read);
            assert_eq!(with(&own, &[(alex, Level::None)]).level(alex), Level::None);
        }
    }

    #[test]
    fn servers_by_nfs_count_as_one_user_and_one_group() {
        let media = Who::Servers(3102, 3103);
        let start = |kind: &str, e: Vec<Value>| Acl { acltype: kind.into(), uid: Some(0), gid: Some(0), acl: Some(e) };
        let new = start("NFS4", vec![json!({ "tag": "owner@", "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null })]);
        let o = |tag: &str| json!({ "tag": tag, "default": false, "perms": { "READ": tag == "USER_OBJ", "WRITE": tag == "USER_OBJ", "EXECUTE": tag == "USER_OBJ" }, "id": null });
        let old = start("POSIX1E", vec![o("USER_OBJ"), o("GROUP_OBJ"), o("OTHER")]);
        for a in [new, old] {
            let with = |a: &Acl, l: &[(Who, Level)]| Acl { acl: Some(a.with(l)), ..a.clone() };
            // a group that the user is in as well is no help
            assert_eq!(with(&a, &[(Who::Group(3001), Level::Change)]).level(media), Level::None);
            assert_eq!(with(&a, &[(Who::Group(3103), Level::Change)]).level(media), Level::Change);
            // they keep what they had by way of everybody
            let open = with(&a, &[(Who::Everybody, Level::Read)]);
            assert_eq!(open.level(media), Level::Read);
            assert_eq!(with(&open, &[(Who::Everybody, Level::None)]).level(media), Level::None);
            let kept = with(&open, &[(media, Level::Read), (Who::Everybody, Level::None)]);
            assert_eq!((kept.level(media), kept.level(Who::Everybody)), (Level::Read, Level::None));
            assert!(kept.entries().iter().any(|e| e["tag"] == "USER" && e["id"] == 3102));
            // nothing is written when nothing is missing, and it can be taken away again
            assert!(!with(&open, &[(media, Level::Read)]).entries().iter().any(|e| e["tag"] == "USER"));
            let more = with(&kept, &[(media, Level::Change)]);
            assert_eq!(more.level(media), Level::Change);
            assert_eq!(with(&more, &[(media, Level::None)]).level(media), Level::None);
            // the owner of the dataset has all of it
            assert_eq!(Acl { uid: Some(3102), ..a.clone() }.level(media), Level::Change);
        }
    }

    #[test]
    fn warns_before_servers_lose_access() {
        let mut r = demo();
        let videos = "/mnt/tank/videos";
        let media = Who::Servers(3102, 3102);
        assert_eq!(r.warning(videos, &[(media, Level::Change), (Who::Group(3001), Level::None)]), None);
        assert!(r.warning(videos, &[(media, Level::Read)]).unwrap().contains("as media. Without Read and Change"));
        assert!(r.short(videos).is_none() && r.short("/mnt/tank/archive").is_none());
        // a folder in a dataset, and one whose servers have nothing yet
        r.add_servers("/mnt/tank/photos/2026", Some(("media".into(), 3102, 3102)), false);
        r.add_servers("/mnt/tank/photos", Some(("media".into(), 3102, 3102)), true);
        r.add_servers("/mnt/tank/photos-old", None, true);
        assert_eq!(r.servers.len(), 3);
        assert!(r.short("/mnt/tank/photos").unwrap().write);
        assert_eq!(r.summary("/mnt/tank/photos"), "Servers by NFS (media) have no access, family may read and change");
        // no user picked for the share: any loss may matter
        r.add_servers("/mnt/tank/audio", None, false);
        assert_eq!(r.warning("/mnt/tank/audio", &[(Who::Group(3001), Level::Change)]), None);
        assert!(r.warning("/mnt/tank/audio", &[(Who::Group(3001), Level::Read)]).is_some());
    }

    #[test]
    fn a_new_list_forgets_the_old_one() {
        let deny = json!({ "tag": "GROUP", "type": "DENY", "perms": { "BASIC": "READ" }, "flags": { "BASIC": "INHERIT" }, "id": 9 });
        let media = Who::Servers(3900, 3900);
        for kind in ["NFS4", "POSIX1E"] {
            let old = Acl { acltype: kind.into(), uid: Some(7), gid: Some(8), acl: Some(vec![deny.clone()]) };
            assert!(old.problem().is_some());
            let new = Acl { acltype: kind.into(), uid: Some(0), gid: Some(0), acl: Some(old.fresh(&[(media, Level::Read), (Who::Group(3001), Level::Change), (Who::Everybody, Level::None)])) };
            assert_eq!(new.problem(), None);
            assert_eq!([media, Who::Group(3001), Who::Group(9), Who::Everybody].map(|w| new.level(w)), [Level::Read, Level::Change, Level::None, Level::None]);
            assert_eq!(new.groups(), [3001]);
        }
    }

    #[test]
    fn lines_and_names() {
        let r = demo();
        assert_eq!(r.summary("/mnt/tank/videos"), "Servers by NFS (media) may read and change, family may read and change, guests may read");
        assert_eq!(r.summary("/mnt/tank/apps"), "Only its owner and admins");
        assert_eq!((r.whom("/mnt/tank/apps").len(), r.whom("/mnt/tank/videos").len()), (6, 7));
        assert_eq!(name_problem(&r, "kim"), None);
        for bad in ["", "Kim", "a b", "1x", "alex", "family", "@x"] {
            assert!(name_problem(&r, bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn who_may_use_an_inner_dataset_gets_through() {
        let e = |tag: &str, id: i64, what: &str| json!({ "tag": tag, "type": "ALLOW", "perms": { "BASIC": what }, "flags": { "BASIC": "INHERIT" }, "id": id });
        let of = |list: Vec<Value>| Acl { acltype: "NFS4".into(), uid: Some(0), gid: Some(0), acl: Some(list) };
        let outer = of(vec![e("GROUP", 5001, "READ")]);
        let inner = of(vec![e("GROUP", 5000, "MODIFY"), e("GROUP", 5001, "READ"), e("USER", 4000, "READ"), e("USER", 4001, "TRAVERSE")]);
        let new = Acl { acl: Some(outer.passing(&[inner.clone()])), ..outer.clone() };
        let more = &new.acl.as_ref().unwrap()[1..];
        assert_eq!(more.iter().map(|e| (e["id"].as_i64().unwrap(), e["perms"]["BASIC"].as_str().unwrap(), e["flags"]["BASIC"].as_str().unwrap())).collect::<Vec<_>>(), [(4000, "TRAVERSE", "NOINHERIT"), (5000, "TRAVERSE", "NOINHERIT")]);
        // that is no access, and once is enough
        assert_eq!((new.level(Who::Group(5000)), new.passing(&[inner.clone()]).len()), (Level::None, 3));
        // the older kind
        let p = |tag: &str, id: Value, r: bool| json!({ "tag": tag, "default": false, "perms": { "READ": r, "WRITE": false, "EXECUTE": r }, "id": id });
        let old = Acl { acltype: "POSIX1E".into(), uid: Some(0), gid: Some(0), acl: Some(vec![p("USER_OBJ", Value::Null, true), p("GROUP_OBJ", Value::Null, true), p("OTHER", Value::Null, false)]) };
        let list = old.passing(&[inner]);
        assert_eq!(list.iter().filter(|e| e["tag"] == "GROUP" || e["tag"] == "USER").count(), 3);
        assert_eq!(list.last().unwrap()["perms"]["EXECUTE"], true);
        assert_eq!(list.last().unwrap()["tag"], "MASK");
    }
}
