//! The shares of a TrueNAS: what there is of each dataset, what the user wants, and the changes
//! from one to the other. TrueNAS Scale 25.04 and later.

use super::rights::{Level, Who};
use super::copies::Copy;
use super::watch::Space;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// The user that the web page of TrueNAS signs in with.
pub const ADMIN: &str = "truenas_admin";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct Smb {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub purpose: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Nfs {
    pub id: i64,
    pub path: String,
    pub enabled: bool,
    pub ro: bool,
    pub networks: Vec<String>,
    pub hosts: Vec<String>,
    pub maproot_user: Option<String>,
    pub maproot_group: Option<String>,
    pub mapall_user: Option<String>,
    pub mapall_group: Option<String>,
    /// How servers sign in. Empty or SYS: by their address, as Crawlspace mounts them.
    pub security: Vec<String>,
    pub comment: String,
    pub expose_snapshots: bool,
}

impl Nfs {
    fn is_for_nobody(&self) -> bool {
        self.networks.is_empty() && !self.hosts.is_empty() && self.hosts.iter().all(|h| h == NOBODY)
    }

    /// The description for the list in TrueNAS, where the two shares of a dataset look the same
    /// without one. What somebody typed there stays.
    fn description(&self) -> String {
        const OURS: [&str; 3] = ["Read Only", "Read and Change", "No server yet"];
        if !self.comment.trim().is_empty() && !OURS.contains(&self.comment.as_str()) {
            return self.comment.clone();
        }
        OURS[if self.is_for_nobody() { 2 } else { !self.ro as usize }].into()
    }
}

/// A user of the NAS that files can belong to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    pub id: i64,
    pub name: String,
    /// Its own group.
    pub group: String,
    /// Its number on the system.
    pub uid: i64,
}

/// The user that all servers are by NFS. Crawlspace makes it, so that nobody has to make users
/// for servers.
pub const SERVERS: &str = "servers";

/// Its number, the same on every TrueNAS where that is free: the one that it has already, or one
/// far above those that TrueNAS gives.
pub fn servers_number<'a>(all: impl Iterator<Item = &'a Reading>) -> i64 {
    all.flat_map(|r| &r.people).find(|p| p.name == SERVERS).map_or(3900, |p| p.uid)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Dataset {
    /// Such as tank/media/movies.
    pub id: String,
    /// Where it is, such as /mnt/tank/media/movies. Empty while it is locked.
    pub path: String,
    pub used: u64,
    pub locked: bool,
    /// What only its older versions hold.
    pub older: u64,
    /// Nothing can be changed in it, its permissions neither.
    pub read_only: bool,
}

impl Dataset {
    /// The last part of its name.
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or_default()
    }

    /// Not a whole pool, and not one that TrueNAS made for itself.
    pub fn is_ours(&self) -> bool {
        self.id.contains('/') && !self.id.split('/').any(|p| p.starts_with('.') || ["ix-apps", "ix-applications", "ix-virt", "iocage"].contains(&p))
    }
}

/// Everything that is read of a NAS at once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    pub version: String,
    pub datasets: Vec<Dataset>,
    /// Those that are copies from another TrueNAS. They are not among the datasets.
    pub copies: Vec<Copy>,
    pub smb: Vec<Smb>,
    pub nfs: Vec<Nfs>,
    /// The services that run, such as "nfs".
    pub on: Vec<String>,
    pub people: Vec<Person>,
    pub pools: Vec<String>,
    /// How full each pool is. The total is what files can use, without what the drives keep twice.
    pub space: Vec<Space>,
    /// Who is connected by NFS now: the address, and the path if TrueNAS knows it. It does not for
    /// NFS 4, which is what Ubuntu uses.
    pub guests: Vec<(String, Option<String>)>,
    /// The public keys of the user that this signs in as, one on each line.
    pub keys: String,
    pub health: super::health::Health,
    /// The datasets of which it keeps an older version each night, without a backup, and for how
    /// many days.
    pub nights: Vec<super::health::Night>,
    /// When a task of TrueNAS took the last snapshot of each dataset, in seconds.
    pub taken: std::collections::BTreeMap<String, i64>,
}

/// What a new dataset is for: its rights and how it tells names apart (share_type of TrueNAS).
pub const KINDS: [(&str, &str); 3] = [("SMB and NFS", "MULTIPROTOCOL"), ("SMB", "SMB"), ("NFS", "NFS")];

/// What is wrong with the name for a new dataset in `parent`.
pub fn dataset_problem(r: &Reading, parent: &str, name: &str) -> Option<&'static str> {
    let ok = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(ok) || name.len() > 80 {
        return Some("Use letters, digits, - and _ for the name.");
    }
    let id = format!("{parent}/{name}");
    r.datasets.iter().any(|d| d.id.eq_ignore_ascii_case(&id)).then_some("There is a dataset with this name already.")
}

/// The address in what the NFS server writes down, such as 192.168.1.5:790 or [fe80::1]:790.
pub fn guest(text: &str) -> Option<String> {
    let text = text.trim().trim_matches('"');
    let ip = text.rsplit_once(':').map_or(text, |(ip, _)| ip).trim_matches(['[', ']']);
    ip.parse::<std::net::IpAddr>().ok().map(|ip| ip.to_string())
}

/// Whether the same key is among some, whatever comment it has.
pub fn has_key(keys: &str, key: &str) -> bool {
    let bare = |k: &str| k.split_whitespace().nth(1).map(String::from);
    bare(key).is_some_and(|k| keys.lines().any(|l| l.split_whitespace().any(|p| p == k)))
}

/// The NFS shares of a dataset, as this app makes them: one for the servers that may read, picked
/// ones or the whole network, and one more for those that may change files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Access {
    /// The share for those that may read, or for a whole network.
    pub wide: Option<Nfs>,
    /// The one for the servers it names, to read and change.
    pub named: Option<Nfs>,
}

impl Reading {
    pub fn smb_of(&self, d: &Dataset) -> Option<&Smb> {
        self.smb.iter().find(|s| !d.path.is_empty() && s.path.trim_end_matches('/') == d.path)
    }

    fn nfs_of(&self, d: &Dataset) -> Vec<&Nfs> {
        self.nfs.iter().filter(|s| !d.path.is_empty() && s.path.trim_end_matches('/') == d.path).collect()
    }

    /// None: the shares are made in another way, so they are left alone.
    pub fn access(&self, d: &Dataset) -> Option<Access> {
        let only_named = |s: &Nfs| !s.ro && s.networks.is_empty() && !s.hosts.is_empty();
        let mut a = Access::default();
        for s in self.nfs_of(d) {
            let place = if only_named(s) { &mut a.named } else { &mut a.wide };
            if place.is_some() || !s.enabled {
                return None;
            }
            *place = Some(s.clone());
        }
        Some(a)
    }

    /// The shares for the user of Crawlspace that lack their description, as they should be.
    pub fn undescribed(&self) -> Vec<Nfs> {
        let ours = |s: &&Nfs| s.enabled && s.mapall_user.as_deref() == Some(SERVERS);
        self.nfs.iter().filter(ours).map(|s| Nfs { comment: s.description(), ..s.clone() }).filter(|s| !self.nfs.contains(s)).collect()
    }

    /// A folder in it, not a dataset, that is shared by NFS.
    fn nfs_inside(&self, d: &Dataset) -> Option<String> {
        self.nfs.iter().filter(|s| s.enabled).map(|s| s.path.trim_end_matches('/')).find(|p| *p != d.path && self.own(p) == Some(d)).map(|p| p[d.path.len()..].trim_matches('/').into())
    }

    /// The dataset that a path is in.
    fn own(&self, p: &str) -> Option<&Dataset> {
        self.datasets.iter().filter(|x| !x.path.is_empty() && (p == x.path || p.starts_with(&format!("{}/", x.path)))).max_by_key(|x| x.path.len())
    }

    /// Whom servers are on a dataset that gets NFS now: like the other shares on it.
    pub fn usual_owner(&self) -> Option<(String, String)> {
        self.nfs.iter().rev().find_map(|s| Some((s.mapall_user.clone().filter(|u| !u.is_empty())?, s.mapall_group.clone().unwrap_or_default()))).or_else(|| Some((SERVERS.into(), SERVERS.into())))
    }

    pub fn is_nfs(&self, d: &Dataset) -> bool {
        self.nfs_of(d).iter().any(|s| s.enabled)
    }

    /// Shares of folders inside it that are not a dataset themselves.
    pub fn inside(&self, d: &Dataset) -> Vec<String> {
        let mut all: Vec<String> = self.smb.iter().map(|s| (&s.path, "SMB")).chain(self.nfs.iter().map(|s| (&s.path, "NFS"))).filter(|(p, _)| p.trim_end_matches('/') != d.path && self.own(p) == Some(d)).map(|(p, how)| format!("{} by {how}", p[d.path.len()..].trim_matches('/'))).collect();
        all.sort();
        all.dedup();
        all
    }
}

/// What the user wants for a dataset.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Wish {
    pub smb: bool,
    pub nfs: bool,
    /// What every server in the network may, also one that is not picked. A share is open to
    /// everybody in the world when it names nobody, so None never makes one like that.
    pub all: Level,
    /// The servers, by their names in DNS, that may read, beside those of the network.
    pub readers: Vec<String>,
    /// Those that may change files as well.
    pub writers: Vec<String>,
    /// The network for `all`, such as 192.168.1.0/24.
    pub network: String,
    /// Whom the files written by NFS belong to: a user and its group. None: the user on the server.
    pub owner: Option<(String, String)>,
    /// The shares that somebody else made become ours. Who has them now, beside `writers`.
    pub over: Option<Over>,
}

/// Who may use shares that are taken over.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Over {
    /// Empty: everybody could, so the network of the wish is taken.
    pub networks: Vec<String>,
}

/// What taking over the NFS shares of a dataset would begin with. None: there is nothing to take
/// over. An error: why they stay as they are.
/// `name_of` knows the DNS name for an address, if there is just one.
pub fn take_over(r: &Reading, d: &Dataset, network: &str, name_of: impl Fn(&str) -> Option<String>) -> Option<Result<Wish, String>> {
    let all: Vec<&Nfs> = r.nfs_of(d).into_iter().filter(|s| s.enabled).collect();
    let mapped = |u: &Option<String>| u.as_ref().is_some_and(|u| !u.is_empty());
    let named = |h: &String| name_of(h.split('/').next().unwrap_or_default());
    let foreign = r.access(d).is_none() || all.iter().any(|s| !mapped(&s.mapall_user) || s.hosts.iter().any(|h| named(h).is_some_and(|n| !n.eq_ignore_ascii_case(h))));
    if all.is_empty() || !foreign {
        return None;
    }
    let no = |why: &str| Some(Err(why.to_string()));
    if all.iter().any(|s| s.security.iter().any(|k| k != "SYS")) {
        return no("Servers sign in to them with Kerberos, which Crawlspace does not do.");
    }
    if let Some(folder) = r.nfs_inside(d) {
        return Some(Err(format!("The folder {folder} in it has an NFS share of its own, and its servers could lose their access.")));
    }
    let everybody = |s: &Nfs| s.networks.is_empty() && s.hosts.is_empty();
    let wide: Vec<&&Nfs> = all.iter().filter(|s| everybody(s) || !s.networks.is_empty()).collect();
    let every = match &wide[..] {
        [] => Level::None,
        w if w.iter().any(|s| !s.ro) => Level::Change,
        _ => Level::Read,
    };
    if every == Level::Change && all.iter().any(|s| s.ro) {
        return no("Some may only read it while a whole network may change files, and Crawlspace can't keep that apart.");
    }
    let hosts = |ro: bool| {
        let mut h: Vec<String> = all.iter().filter(|s| s.ro == ro).flat_map(|s| &s.hosts).filter(|h| *h != NOBODY).map(|h| named(h).unwrap_or(h.clone()).to_lowercase()).collect();
        h.sort();
        h.dedup();
        h
    };
    let mut networks: Vec<String> = if wide.iter().any(|s| everybody(s)) { vec![] } else { wide.iter().flat_map(|s| s.networks.clone()).collect() };
    networks.dedup();
    let (writers, readers) = if every == Level::Change { (vec![], hosts(false)) } else { (hosts(false), hosts(true)) };
    Some(Ok(Wish {
        smb: r.smb_of(d).is_some_and(|s| s.enabled),
        nfs: true,
        all: every,
        readers,
        writers,
        network: networks.first().cloned().unwrap_or(network.into()),
        owner: Some((SERVERS.into(), SERVERS.into())),
        over: Some(Over { networks }),
    }))
}

/// Who may do what by these shares now, such as "a.lan may change files".
pub fn who_now(r: &Reading, d: &Dataset) -> String {
    let one = |s: &Nfs| {
        if s.is_for_nobody() {
            return "No server may use it yet".to_string();
        }
        let whom: Vec<&str> = s.networks.iter().chain(&s.hosts).map(String::as_str).collect();
        format!("{} may {}", if whom.is_empty() { "Everybody".into() } else { whom.join(", ") }, if s.ro { "read" } else { "read and change" })
    };
    r.nfs_of(d).into_iter().filter(|s| s.enabled).map(one).collect::<Vec<_>>().join("; ")
}

impl Wish {
    /// What there is now.
    pub fn of(r: &Reading, d: &Dataset) -> Wish {
        let a = r.access(d).unwrap_or_default();
        let any = a.wide.as_ref().or(a.named.as_ref());
        Wish {
            smb: r.smb_of(d).is_some_and(|s| s.enabled),
            nfs: r.is_nfs(d),
            all: a.wide.as_ref().filter(|w| !w.networks.is_empty() || w.hosts.is_empty()).map_or(Level::None, |w| if w.ro { Level::Read } else { Level::Change }),
            readers: a.wide.iter().flat_map(|w| &w.hosts).filter(|h| *h != NOBODY).cloned().collect(),
            writers: a.named.as_ref().map(|n| n.hosts.clone()).unwrap_or_default(),
            network: a.wide.as_ref().and_then(|w| w.networks.first().cloned()).unwrap_or_default(),
            owner: any.and_then(|n| Some((n.mapall_user.clone().filter(|u| !u.is_empty())?, n.mapall_group.clone().unwrap_or_default()))),
            over: None,
        }
    }

    /// Whom the servers are gets the files, where that is not so yet.
    pub fn grant(&self, d: &Dataset) -> Option<Change> {
        let (user, group) = self.owner.clone()?;
        Some(Change::Grant { path: d.path.clone(), user, group, write: self.all == Level::Change || !self.writers.is_empty() })
    }
}

/// One call to the NAS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    MakeSmb { name: String, path: String, purpose: &'static str },
    /// Turns on one that is there but off.
    EnableSmb(i64),
    /// The kind of an existing share: whether NFS may use the files too.
    Purpose(i64, &'static str),
    DropSmb(i64),
    MakeNfs(Nfs),
    /// With all that is in it: TrueNAS looks at each change alone, so their order counts.
    SetNfs(Nfs),
    DropNfs(i64),
    /// A service, now and at each start.
    Run(&'static str),
    /// The user for the servers, with this number if it is free.
    MakeUser(i64),
    /// Access to the files for whom the servers are, if they don't have it yet.
    Grant { path: String, user: String, group: String, write: bool },
    /// The same for files that others wrote, each with rights of its own: after a snapshot.
    GrantAll { path: String, user: String, group: String, write: bool },
    /// Other levels for people and groups, also for the files that are there, after a snapshot. The
    /// servers keep theirs, and get what their shares need. With the names, for the user.
    Rights { path: String, new: Vec<(Who, String, Level)> },
}

/// A share that no server may use yet names the TrueNAS itself, which never mounts it: without any
/// name in it, everybody could.
const NOBODY: &str = "127.0.0.1";

const ALONE: &str = "DEFAULT_SHARE";
const TOGETHER: &str = "MULTIPROTOCOL_SHARE";

/// The changes, in the order in which TrueNAS takes them.
pub fn changes(r: &Reading, d: &Dataset, w: &Wish) -> Result<Vec<Change>, &'static str> {
    if d.path.is_empty() || d.locked {
        return Err("This dataset is locked. Unlock it on the web page of the TrueNAS first.");
    }
    let mut out = vec![];
    let purpose = if w.nfs { TOGETHER } else { ALONE };
    match (r.smb_of(d), w.smb) {
        (None, true) => out.push(Change::MakeSmb { name: free_name(r, d.name()), path: d.path.clone(), purpose }),
        (Some(s), true) => {
            // (other kinds were picked in TrueNAS for a reason)
            if s.purpose != purpose && [ALONE, TOGETHER].contains(&s.purpose.as_str()) {
                out.push(Change::Purpose(s.id, purpose));
            }
            if !s.enabled {
                out.push(Change::EnableSmb(s.id));
            }
        }
        (Some(s), false) if s.enabled => out.push(Change::DropSmb(s.id)),
        _ => {}
    }
    let known = r.access(d);
    match (known, w.nfs) {
        (_, true) if w.over.is_some() => out.extend(nfs_over(r, d, w)?),
        // (they are off, so nobody loses anything)
        (None, true) if !r.is_nfs(d) => {
            out.extend(r.nfs_of(d).iter().map(|s| Change::DropNfs(s.id)));
            out.extend(nfs(d, Access::default(), w)?);
        }
        (None, true) => {
            if *w != (Wish { smb: w.smb, ..Wish::of(r, d) }) {
                return Err("The NFS shares of this dataset were made in another way. Press Take Over first.");
            }
        }
        (_, false) => out.extend(r.nfs_of(d).iter().map(|s| Change::DropNfs(s.id))),
        (Some(a), true) => out.extend(nfs(d, a, w)?),
    }
    let owner = w.owner.as_ref().filter(|_| out.iter().any(|c| matches!(c, Change::MakeNfs(_) | Change::SetNfs(_))));
    if owner.is_some_and(|(u, _)| u == SERVERS) && !r.people.iter().any(|p| p.name == SERVERS) {
        out.insert(0, Change::MakeUser(servers_number(std::iter::empty())));
    }
    for (service, wanted) in [("cifs", w.smb), ("nfs", w.nfs)] {
        if wanted && !r.on.iter().any(|s| s == service) {
            out.push(Change::Run(service));
        }
    }
    if let Some((user, group)) = owner {
        let (path, user, group, write) = (d.path.clone(), user.clone(), group.clone(), w.all == Level::Change || !w.writers.is_empty());
        if w.over.is_some() {
            // (before the servers become this user, so that they always have their files)
            let at = out.iter().position(|c| !matches!(c, Change::MakeUser(_))).unwrap_or(out.len());
            out.insert(at, Change::GrantAll { path, user, group, write });
        } else {
            out.extend(w.grant(d));
        }
    }
    Ok(out)
}

/// The two shares as they should be, one for reading and one for changing, made from what is there.
fn wanted(d: &Dataset, a: &Access, w: &Wish) -> Result<Access, &'static str> {
    let writers = if w.all == Level::Change { vec![] } else { clean(&w.writers) };
    // (nobody can be in both)
    let readers: Vec<String> = clean(&w.readers).into_iter().filter(|h| !writers.iter().any(|x| x.eq_ignore_ascii_case(h))).collect();
    let now = match &w.over {
        Some(o) => o.networks.clone(),
        None => a.wide.as_ref().map(|s| s.networks.clone()).unwrap_or_default(),
    };
    // (somebody made it so in TrueNAS, and nothing closes by itself)
    let everybody = w.over.is_none() && w.all != Level::None && a.wide.as_ref().is_some_and(|s| s.networks.is_empty() && s.hosts.is_empty());
    let networks = if w.all == Level::None || everybody {
        vec![]
    } else if !now.is_empty() {
        now
    } else {
        network(&w.network).ok_or("Type the network of the servers first, such as 192.168.1.0/24.")?;
        vec![w.network.clone()]
    };
    let readers = if !everybody && networks.is_empty() && readers.is_empty() && writers.is_empty() { vec![NOBODY.to_string()] } else { readers };
    let described = |s: Nfs| Nfs { comment: s.description(), ..s };
    let one = |old: &Option<Nfs>, s: Nfs| described(owned(w, Nfs { ro: s.ro, networks: s.networks, hosts: s.hosts, ..old.clone().unwrap_or(Nfs { path: d.path.clone(), enabled: true, ..Default::default() }) }));
    Ok(Access {
        // (never one without a name in it: that would be open to everybody)
        wide: (everybody || !networks.is_empty() || !readers.is_empty()).then(|| one(&a.wide, Nfs { ro: w.all != Level::Change, networks, hosts: if everybody { vec![] } else { readers }, ..Default::default() })),
        named: (!writers.is_empty()).then(|| one(&a.named, Nfs { hosts: writers, ..Default::default() })),
    })
}

/// From one to the other. TrueNAS lets a server be in one of the two only, also between two
/// changes: first it goes out of the one, then into the other.
fn nfs(d: &Dataset, a: Access, w: &Wish) -> Result<Vec<Change>, &'static str> {
    let new = wanted(d, &a, w)?;
    let put = |old: &Option<Nfs>, new: Option<Nfs>| match (old, new) {
        (None, Some(n)) => Some(Change::MakeNfs(n)),
        (Some(o), Some(n)) if !same(o, &n) => Some(Change::SetNfs(n)),
        (Some(o), None) => Some(Change::DropNfs(o.id)),
        _ => None,
    };
    let moves = |from: &Option<Nfs>, to: &Option<Nfs>| from.iter().flat_map(|s| &s.hosts).any(|h| to.iter().flat_map(|s| &s.hosts).any(|x| x.eq_ignore_ascii_case(h)));
    let (reading, changing) = (put(&a.wide, new.wide.clone()), put(&a.named, new.named.clone()));
    let all = match (moves(&a.named, &new.wide), moves(&a.wide, &new.named)) {
        (true, true) => {
            // both ways at once: one more step, without those that come from the other
            let mut less = new.wide.clone().unwrap_or_default();
            less.hosts.retain(|h| !a.named.iter().flat_map(|s| &s.hosts).any(|x| x.eq_ignore_ascii_case(h)));
            if less.networks.is_empty() && less.hosts.is_empty() {
                vec![put(&a.wide, None), changing, put(&None, new.wide.map(|s| Nfs { id: 0, ..s }))]
            } else {
                vec![put(&a.wide, Some(less)), changing, new.wide.map(Change::SetNfs)]
            }
        }
        (true, false) => vec![changing, reading],
        _ if new.named.is_none() => vec![changing, reading],
        _ => vec![reading, changing],
    };
    Ok(all.into_iter().flatten().collect())
}

/// The same out of what others made: shares that are too many go first.
fn nfs_over(r: &Reading, d: &Dataset, w: &Wish) -> Result<Vec<Change>, &'static str> {
    let all = r.nfs_of(d);
    let on = |s: &&&Nfs| s.enabled;
    let wide = all.iter().filter(on).find(|s| !s.networks.is_empty()).or(all.iter().filter(on).find(|s| s.ro || s.hosts.is_empty())).copied();
    let named = all.iter().filter(on).find(|s| !s.ro && s.networks.is_empty() && !s.hosts.is_empty() && wide.map(|w| w.id) != Some(s.id)).copied();
    let mut out: Vec<Change> = all.iter().filter(|s| ![wide, named].iter().flatten().any(|k| k.id == s.id)).map(|s| Change::DropNfs(s.id)).collect();
    out.extend(nfs(d, Access { wide: wide.cloned(), named: named.cloned() }, w)?);
    Ok(out)
}

fn owned(w: &Wish, s: Nfs) -> Nfs {
    match &w.owner {
        // (TrueNAS takes only one of the two)
        Some((u, g)) => Nfs { mapall_user: Some(u.clone()), mapall_group: Some(g.clone()).filter(|g| !g.is_empty()), maproot_user: None, maproot_group: None, ..s },
        None if s.mapall_user.as_ref().is_some_and(|u| !u.is_empty()) => Nfs { mapall_user: None, mapall_group: None, ..s },
        None => s,
    }
}

fn clean(names: &[String]) -> Vec<String> {
    let mut all = names.to_vec();
    all.sort();
    all.dedup();
    all
}

fn same(a: &Nfs, b: &Nfs) -> bool {
    let sorted = |s: &Nfs| {
        let mut h = s.hosts.clone();
        h.sort();
        // (a description alone is nothing to ask the user about)
        Nfs { hosts: h, comment: String::new(), ..s.clone() }
    };
    sorted(a) == sorted(b)
}

/// A name that no SMB share has yet; Windows does not tell upper from lower case.
fn free_name(r: &Reading, name: &str) -> String {
    let used = |n: &str| r.smb.iter().any(|s| s.name.eq_ignore_ascii_case(n));
    std::iter::once(name.to_string()).chain((2..).map(|i| format!("{name}-{i}"))).find(|n| !used(n)).unwrap()
}

/// "192.168.1.0/24" of a private network.
pub fn network(typed: &str) -> Option<(Ipv4Addr, u8)> {
    let (ip, bits) = typed.split_once('/')?;
    let (ip, bits) = (ip.parse::<Ipv4Addr>().ok()?, bits.parse::<u8>().ok()?);
    (ip.is_private() && (8..=32).contains(&bits) && u32::from(ip) & !(u32::MAX << (32 - bits as u32).min(31)) == 0).then_some((ip, bits))
}

/// Whether an address is in a network such as 192.168.1.0/24.
pub fn is_in(typed: &str, ip: &str) -> bool {
    let (Some((net, bits)), Ok(ip)) = (network(typed), ip.parse::<Ipv4Addr>()) else { return false };
    (u32::from(net) ^ u32::from(ip)) >> (32 - bits as u32) == 0
}

/// The network around an address, by the usual size of one at home.
pub fn network_of(ip: Ipv4Addr) -> String {
    let [a, b, c, _] = ip.octets();
    format!("{a}.{b}.{c}.0/24")
}

impl Change {
    /// For the list of what will change: a title and a line below it.
    pub fn text(&self) -> (String, String) {
        let who = |s: &Nfs| {
            let whom = match (&s.networks[..], &s.hosts[..]) {
                ([], []) => "everybody".to_string(),
                _ if s.is_for_nobody() => return "No server can use it until you add one".into(),
                (n, h) => n.iter().chain(h).cloned().collect::<Vec<_>>().join(", "),
            };
            let files = match s.mapall_user.as_deref() {
                Some(u) if !u.is_empty() => format!(". Files belong to {u}"),
                _ => String::new(),
            };
            format!("{} for {whom}{files}", if s.ro { "Read only" } else { "Read and change" })
        };
        match self {
            Change::MakeSmb { name, .. } => ("Share It by SMB".into(), format!("As {name}. It can take a minute or two until Windows lets you in")),
            Change::EnableSmb(_) => ("Turn the SMB Share On".into(), String::new()),
            Change::Purpose(_, p) if *p == TOGETHER => ("Set the SMB Share to Multi-Protocol".into(), "Because NFS is on too. Open files close for a moment".into()),
            Change::Purpose(..) => ("Set the SMB Share to Its Default Kind".into(), "Because NFS is off. Open files close for a moment".into()),
            Change::DropSmb(_) => ("Remove the SMB Share".into(), "The files stay".into()),
            Change::MakeNfs(s) => ("Share It by NFS".into(), who(s)),
            Change::SetNfs(s) => ("Change the NFS Share".into(), who(s)),
            Change::DropNfs(_) => ("Remove an NFS Share".into(), "The files stay. Servers that have it mounted lose it".into()),
            Change::MakeUser(_) => ("Make a User for the Servers".into(), format!("Named {SERVERS}. All servers use it by NFS, and nobody can sign in with it")),
            Change::Grant { write, .. } => (format!("Let the Servers {} the Files", if *write { "Read and Change" } else { "Read" }), "Where they can't yet. If a folder in it is closed to them, all files get the permissions of the dataset, after a snapshot".into()),
            Change::GrantAll { write, .. } => (format!("Let the Servers {} All the Files", if *write { "Read and Change" } else { "Read" }), "After a snapshot. Every file gets the permissions of the dataset, also what a server wrote as another user".into()),
            Change::Rights { .. } => ("Change Who Has Access".into(), "Also to the files and folders that are there now".into()),
            Change::Run(s) => (format!("Turn On {}", if *s == "nfs" { "NFS" } else { "SMB" }), "The service, now and at each start of the TrueNAS".into()),
        }
    }
}

/// Made-up NAS for `--demo` and for pictures.
pub fn demo() -> Reading {
    let d = |name: &str, gb: u64| Dataset { id: format!("tank/{name}"), path: format!("/mnt/tank/{name}"), used: gb << 30, older: if name == "photos" { 38 << 30 } else { 31 << 30 }, locked: false, read_only: false };
    let smb = |id, name: &str, purpose: &str| Smb { id, name: name.into(), path: format!("/mnt/tank/{name}"), purpose: purpose.into(), enabled: true };
    let nfs = |id, name: &str| Nfs { id, path: format!("/mnt/tank/{name}"), enabled: true, ro: true, networks: vec!["192.168.1.0/24".into()], mapall_user: Some("media".into()), mapall_group: Some("media".into()), ..Default::default() };
    Reading {
        version: "25.10".into(),
        nights: vec![],
        taken: [("tank/archive".to_string(), chrono::Utc::now().timestamp() - 3600)].into(),
        copies: vec![],
        datasets: vec![d("apps", 32), d("archive", 1434), d("audio", 86), d("photos", 640), d("videos", 2150)],
        smb: vec![smb(1, "videos", TOGETHER), smb(2, "photos", ALONE)],
        nfs: vec![nfs(1, "videos"), Nfs { ro: false, networks: vec![], hosts: vec!["media-server.home.arpa".into()], ..nfs(2, "videos") }, nfs(3, "archive")],
        on: vec!["cifs".into(), "nfs".into()],
        pools: vec!["tank".into()],
        space: vec![Space { name: "tank".into(), used: 4342 << 30, total: 7450 << 30 }],
        keys: String::new(),
        health: super::health::demo(),
        guests: vec![("192.168.1.21".into(), None), ("192.168.1.77".into(), None)],
        people: vec![Person { id: 1, name: "alex".into(), group: "alex".into(), uid: 3101 }, Person { id: 2, name: "media".into(), group: "media".into(), uid: 3102 }],
    }
}

/// What a change does to a made-up NAS.
pub fn made_up(r: &mut Reading, c: &Change) {
    let id = 1 + r.nfs.iter().map(|s| s.id).chain(r.smb.iter().map(|s| s.id)).max().unwrap_or(0);
    match c.clone() {
        Change::MakeSmb { name, path, purpose } => r.smb.push(Smb { id, name, path, purpose: purpose.into(), enabled: true }),
        Change::EnableSmb(i) => r.smb.iter_mut().filter(|s| s.id == i).for_each(|s| s.enabled = true),
        Change::Purpose(i, p) => r.smb.iter_mut().filter(|s| s.id == i).for_each(|s| s.purpose = p.into()),
        Change::DropSmb(i) => r.smb.retain(|s| s.id != i),
        Change::MakeNfs(s) => r.nfs.push(Nfs { id, ..s }),
        Change::SetNfs(s) => r.nfs.iter_mut().filter(|o| o.id == s.id).for_each(|o| *o = s.clone()),
        Change::DropNfs(i) => r.nfs.retain(|s| s.id != i),
        Change::Run(s) => r.on.push(s.into()),
        Change::MakeUser(uid) => r.people.push(Person { id: 9, name: SERVERS.into(), group: SERVERS.into(), uid }),
        Change::Grant { .. } | Change::GrantAll { .. } | Change::Rights { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What TrueNAS insists on after each change: a server is in one share only. And none of ours is
    /// open to everybody.
    fn checked(r: &Reading, d: &Dataset) {
        let ours: Vec<&Nfs> = r.nfs_of(d);
        let mut hosts: Vec<_> = ours.iter().flat_map(|s| &s.hosts).collect();
        let n = hosts.len();
        hosts.sort();
        hosts.dedup();
        assert_eq!(hosts.len(), n);
        assert!(ours.iter().all(|s| !s.hosts.is_empty() || !s.networks.is_empty()));
    }

    fn after(r: &Reading, name: &str, edit: impl Fn(&mut Wish)) -> (Vec<Change>, Reading) {
        let d = r.datasets.iter().find(|d| d.name() == name).unwrap();
        let mut w = Wish::of(r, d);
        edit(&mut w);
        let all = changes(r, d, &w).unwrap();
        let mut new = r.clone();
        for c in &all {
            made_up(&mut new, c);
            checked(&new, d);
        }
        // once is enough
        let mut again = Wish::of(&new, d);
        again.network = w.network.clone();
        w.writers.sort();
        w.readers.sort();
        if w.all == Level::Change || !w.nfs {
            w.writers.clear();
        }
        w.readers.retain(|h| !w.writers.contains(h));
        if w.nfs {
            assert_eq!(again, w);
        }
        assert_eq!(changes(&new, d, &again).unwrap(), []);
        (all, new)
    }

    #[test]
    fn nothing_to_do_changes_nothing() {
        let r = demo();
        for d in &r.datasets {
            assert_eq!(changes(&r, d, &Wish::of(&r, d)).unwrap(), [], "{}", d.id);
        }
    }

    #[test]
    fn both_ways_at_once() {
        let r = demo();
        let (all, new) = after(&r, "audio", |w| {
            (w.smb, w.nfs, w.network) = (true, true, "192.168.1.0/24".into());
            w.all = Level::Read;
            w.writers = vec!["web.lan".into(), "a.lan".into()];
            w.owner = Some(("media".into(), "media".into()));
        });
        assert_eq!(all.iter().map(|c| c.text().0).collect::<Vec<_>>(), ["Share It by SMB", "Share It by NFS", "Share It by NFS", "Let the Servers Read and Change the Files"]);
        let ours: Vec<_> = new.nfs.iter().filter(|s| s.path.ends_with("/audio")).collect();
        assert!(ours[0].ro && ours[0].networks == ["192.168.1.0/24"] && ours[0].hosts.is_empty());
        assert!(!ours[1].ro && ours[1].networks.is_empty() && ours[1].hosts == ["a.lan", "web.lan"]);
        assert!(ours.iter().all(|s| s.mapall_user.as_deref() == Some("media")));
        // NFS off again: the kind of the SMB share goes back
        let (all, new) = after(&new, "audio", |w| w.nfs = false);
        assert_eq!(all.len(), 3);
        assert_eq!(new.smb.last().unwrap().purpose, ALONE);
    }

    #[test]
    fn a_server_gets_and_loses_the_right_to_change() {
        let r = demo();
        let (all, _) = after(&r, "archive", |w| w.writers.push("web.lan".into()));
        assert!(matches!(&all[..], [Change::MakeNfs(s), Change::Grant { write: true, .. }] if s.hosts == ["web.lan"] && s.mapall_user.as_deref() == Some("media")));
        let (all, _) = after(&r, "videos", |w| w.writers.push("web.lan".into()));
        assert!(matches!(&all[..], [Change::SetNfs(s), Change::Grant { .. }] if s.id == 2 && s.hosts.len() == 2));
        let (all, _) = after(&r, "videos", |w| w.writers.clear());
        assert_eq!(all, [Change::DropNfs(2)]);
        // everybody may: the second share is not needed
        let (all, _) = after(&r, "videos", |w| w.all = Level::Change);
        assert!(matches!(&all[..], [Change::DropNfs(2), Change::SetNfs(s), Change::Grant { write: true, .. }] if !s.ro));
    }

    #[test]
    fn only_picked_servers_get_in() {
        let r = demo();
        let names = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let set = |readers: &'static [&'static str], writers: &'static [&'static str]| move |w: &mut Wish| (w.nfs, w.all, w.readers, w.writers) = (true, Level::None, names(readers), names(writers));
        // a share that was open to the network keeps its servers and loses the network
        let (all, new) = after(&r, "archive", set(&["web.lan"], &[]));
        assert!(matches!(&all[..], [Change::SetNfs(s), Change::Grant { write: false, .. }] if s.id == 3 && s.ro && s.networks.is_empty() && s.hosts == ["web.lan"]));
        // from reading to changing: out of the one before it is in the other
        let (all, new) = after(&new, "archive", set(&[], &["web.lan"]));
        assert!(matches!(&all[..], [Change::DropNfs(3), Change::MakeNfs(s), Change::Grant { .. }] if !s.ro && s.hosts == ["web.lan"]));
        let (_, new) = after(&new, "archive", set(&["a.lan"], &["web.lan"]));
        // two that change places, alone and with others
        let (all, new) = after(&new, "archive", set(&["web.lan"], &["a.lan"]));
        assert!(matches!(&all[..], [Change::DropNfs(_), Change::SetNfs(_), Change::MakeNfs(_), Change::Grant { .. }]));
        let (_, new) = after(&new, "archive", set(&["b.lan", "web.lan"], &["a.lan"]));
        let (all, new) = after(&new, "archive", set(&["a.lan", "b.lan"], &["web.lan"]));
        assert!(matches!(&all[..], [Change::SetNfs(_), Change::SetNfs(_), Change::SetNfs(_), Change::Grant { .. }]));
        let (_, new) = after(&new, "archive", set(&["a.lan", "b.lan", "web.lan"], &[]));
        // and open again, if that is wanted
        let (_, new) = after(&new, "archive", |w| (w.all, w.network) = (Level::Read, "192.168.1.0/24".into()));
        assert_eq!(new.nfs.iter().find(|s| s.path.ends_with("archive")).unwrap().networks, ["192.168.1.0/24"]);
        // nobody at all is not everybody
        let d = r.datasets.iter().find(|d| d.name() == "archive").unwrap();
        let mut w = Wish::of(&r, d);
        set(&[], &[])(&mut w);
        let all = changes(&r, d, &w).unwrap();
        assert!(matches!(&all[..], [Change::SetNfs(s), Change::Grant { .. }] if s.hosts == [NOBODY] && s.networks.is_empty()), "{all:?}");
        let (_, shut) = after(&r, "archive", set(&[], &[]));
        assert!(Wish::of(&shut, d).nfs && Wish::of(&shut, d).readers.is_empty() && who_now(&shut, d) == "No server may use it yet");
        assert_eq!(changes(&shut, d, &Wish::of(&shut, d)).unwrap(), []);
        // each says what it is for
        let says = |r: &Reading| { let mut all: Vec<String> = r.nfs_of(d).iter().map(|s| s.comment.clone()).collect(); all.sort(); all };
        assert_eq!(says(&shut), ["No server yet"]);
        assert_eq!(says(&after(&shut, "archive", set(&["a.lan"], &["b.lan"])).1), ["Read Only", "Read and Change"]);
        let mut old = after(&shut, "archive", set(&["a.lan"], &["b.lan"])).1;
        for s in &mut old.nfs {
            s.comment = if s.ro { "My films".into() } else { String::new() };
            s.mapall_user = Some(SERVERS.into());
        }
        assert_eq!(old.undescribed().iter().map(|s| (s.ro, s.comment.as_str())).collect::<Vec<_>>(), old.nfs.iter().filter(|s| !s.ro).map(|_| (false, "Read and Change")).collect::<Vec<_>>());
        assert_eq!(changes(&old, d, &Wish::of(&old, d)).unwrap(), []);
        assert!(says(&after(&old, "archive", set(&["a.lan", "c.lan"], &["b.lan"])).1).contains(&"My films".to_string()));
        // and the first server takes its place, whatever it may do
        let hosts = |r: &Reading| r.nfs_of(d).iter().flat_map(|s| s.hosts.clone()).collect::<Vec<_>>();
        assert_eq!(hosts(&after(&shut, "archive", set(&["a.lan"], &[])).1), ["a.lan"]);
        let (_, one) = after(&shut, "archive", set(&[], &["a.lan"]));
        assert_eq!(hosts(&one), ["a.lan"]);
        assert_eq!(hosts(&after(&one, "archive", set(&[], &[])).1), [NOBODY]);
        // one that somebody left open to everybody in TrueNAS stays until it is changed
        let mut open = r.clone();
        open.nfs.iter_mut().for_each(|s| s.networks.clear());
        assert_eq!(changes(&open, d, &Wish::of(&open, d)).unwrap(), []);
    }

    #[test]
    fn makes_the_user_for_the_servers_once() {
        let mut r = demo();
        r.nfs.clear();
        let want = |w: &mut Wish| {
            (w.nfs, w.readers) = (true, vec!["web.lan".into()]);
            w.owner = Some((SERVERS.into(), SERVERS.into()));
        };
        let (all, new) = after(&r, "audio", want);
        assert!(matches!(&all[..], [Change::MakeUser(3900), Change::MakeNfs(s), Change::Grant { write: false, .. }] if s.mapall_group.as_deref() == Some(SERVERS)));
        let (all, _) = after(&new, "photos", want);
        assert!(!all.iter().any(|c| matches!(c, Change::MakeUser(_))));
        // another TrueNAS uses the number of the first
        r.people.push(Person { id: 5, name: SERVERS.into(), group: SERVERS.into(), uid: 3950 });
        assert_eq!((servers_number([&demo(), &r].into_iter()), servers_number([&demo()].into_iter())), (3950, 3900));
    }

    #[test]
    fn shares_made_elsewhere_stay() {
        let mut r = demo();
        r.nfs.push(Nfs { id: 9, path: "/mnt/tank/videos".into(), enabled: true, ro: true, networks: vec!["10.0.0.0/8".into()], ..Default::default() });
        let d = r.datasets.iter().find(|d| d.name() == "videos").unwrap();
        let w = Wish::of(&r, d);
        assert_eq!(changes(&r, d, &w).unwrap(), []);
        assert!(changes(&r, d, &Wish { all: Level::Change, ..w.clone() }).is_err());
        assert!(changes(&r, d, &Wish { smb: false, ..w }).is_ok());
        // a kind that was picked in TrueNAS is kept, and so are the networks and root of an old share
        r.smb[1].purpose = "LEGACY_SHARE".into();
        r.nfs = vec![Nfs { id: 4, path: "/mnt/tank/photos".into(), enabled: true, maproot_user: Some("root".into()), networks: vec!["10.0.0.0/8".into(), "192.168.0.0/16".into()], ..Default::default() }];
        let (all, new) = after(&r, "photos", |w| w.all = Level::Read);
        assert!(matches!(&all[..], [Change::SetNfs(s)] if s.ro && s.networks.len() == 2 && s.maproot_user.is_some()));
        assert_eq!(new.smb[1].purpose, "LEGACY_SHARE");
    }

    #[test]
    fn names_and_places() {
        let mut r = demo();
        r.on.clear();
        r.smb.push(Smb { id: 7, name: "Apps".into(), path: "/mnt/tank/apps/files".into(), enabled: true, ..Default::default() });
        let d = r.datasets[0].clone();
        assert_eq!(r.inside(&d), ["files by SMB"]);
        assert_eq!(r.inside(&r.datasets[1]), Vec::<String>::new());
        let all = changes(&r, &d, &Wish { smb: true, ..Default::default() }).unwrap();
        assert!(matches!(&all[..], [Change::MakeSmb { name, .. }, Change::Run("cifs")] if name == "apps-2"));
        // (on without a server is for nobody, never for everybody)
        let all = changes(&r, &d, &Wish { nfs: true, ..Default::default() }).unwrap();
        assert!(matches!(&all[..], [Change::MakeNfs(s), Change::Run("nfs")] if s.is_for_nobody() && s.ro), "{all:?}");
        assert!(changes(&r, &Dataset { locked: true, ..d }, &Wish::default()).is_err());
        let ours = |id: &str| Dataset { id: id.into(), ..Default::default() }.is_ours();
        assert!(ours("tank/a/b") && !ours("tank") && !ours("tank/.system/x") && !ours("tank/ix-apps/y"));
    }

    #[test]
    fn new_datasets_and_keys() {
        let r = demo();
        assert_eq!(dataset_problem(&r, "tank", "music"), None);
        assert_eq!(dataset_problem(&r, "tank/videos", "audio"), None);
        for bad in ["", "Audio", "a/b", "a b", "-x", "@x"] {
            assert!(dataset_problem(&r, "tank", bad).is_some(), "{bad}");
        }
        assert!(has_key("ssh-rsa BBB x\nssh-ed25519 AAA other\n", "ssh-ed25519 AAA me"));
        assert!(!has_key("ssh-ed25519 AAAB x", "ssh-ed25519 AAA me") && !has_key("", ""));
    }

    #[test]
    fn networks() {
        assert!(network("192.168.1.0/24").is_some() && network("10.1.2.3/32").is_some());
        for bad in ["", "192.168.1.5/24", "192.168.1.0", "8.8.8.0/24", "192.168.1.0/33", "x/24"] {
            assert!(network(bad).is_none(), "{bad}");
        }
        assert!(is_in("192.168.1.0/24", "192.168.1.77") && !is_in("192.168.1.0/24", "192.168.3.7") && !is_in("", "192.168.1.7"));
        assert_eq!([guest("192.168.1.5:790"), guest("\"[fd00::7]:790\""), guest("?")], [Some("192.168.1.5".into()), Some("fd00::7".into()), None]);
        assert_eq!(network_of([192, 168, 7, 9].into()), "192.168.7.0/24");
    }

    fn taken(nfs: Vec<Nfs>) -> (Wish, Vec<Change>, Reading) {
        let mut r = demo();
        r.nfs = nfs.into_iter().enumerate().map(|(i, s)| Nfs { id: 10 + i as i64, path: "/mnt/tank/audio".into(), enabled: true, ..s }).collect();
        let d = r.datasets.iter().find(|d| d.name() == "audio").unwrap();
        let name_of = |ip: &str| (ip == "192.168.1.20").then(|| "web.lan".to_string());
        let w = take_over(&r, d, "192.168.1.0/24", name_of).unwrap().unwrap();
        let all = changes(&r, d, &w).unwrap();
        let mut new = r.clone();
        for c in &all {
            made_up(&mut new, c);
            // a server is never in two shares
            let mut hosts: Vec<_> = new.nfs.iter().flat_map(|s| &s.hosts).collect();
            let n = hosts.len();
            hosts.sort();
            hosts.dedup();
            assert_eq!(hosts.len(), n);
        }
        // now it is one of ours, and there is nothing more to do
        assert!(take_over(&new, d, "", name_of).is_none());
        let again = Wish::of(&new, d);
        assert_eq!((again.all, &again.readers, &again.writers, changes(&new, d, &again).unwrap()), (w.all, &w.readers, &w.writers, vec![]));
        assert!(new.nfs.iter().all(|s| s.mapall_user.as_deref() == Some(SERVERS) && s.maproot_user.is_none()));
        (w, all, new)
    }

    fn share(ro: bool, networks: &[&str], hosts: &[&str]) -> Nfs {
        let all = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        Nfs { ro, networks: all(networks), hosts: all(hosts), ..Default::default() }
    }

    #[test]
    fn takes_over_what_others_made() {
        const NET: &str = "192.168.1.0/24";
        let titles = |all: &[Change]| all.iter().map(|c| c.text().0).collect::<Vec<_>>();
        // one for the whole network, as made by hand in TrueNAS
        let (w, all, new) = taken(vec![Nfs { maproot_user: Some("root".into()), ..share(false, &[NET], &[]) }]);
        assert!(w.all == Level::Change && w.writers.is_empty());
        assert_eq!(titles(&all), ["Make a User for the Servers", "Let the Servers Read and Change All the Files", "Change the NFS Share"]);
        assert_eq!((new.nfs.len(), new.nfs[0].ro), (1, false));
        // several servers with a share each
        let (w, all, new) = taken(vec![share(false, &[], &["192.168.1.20"]), share(false, &[], &["b.lan"]), share(true, &[], &["10.0.0.7"])]);
        assert_eq!(w.writers, ["b.lan", "web.lan"]);
        assert!(matches!(&all[2..], [Change::DropNfs(11), Change::SetNfs(a), Change::SetNfs(b)] if a.id == 12 && b.id == 10));
        assert_eq!((new.nfs.len(), &new.nfs[1].hosts, &new.nfs[1].networks), (2, &vec!["10.0.0.7".to_string()], &vec![]));
        assert_eq!((w.all, w.readers), (Level::None, vec!["10.0.0.7".to_string()]));
        // only servers that may change: nobody else gets in
        let (_, all, new) = taken(vec![share(false, &[], &["b.lan"])]);
        assert!(matches!(&all[2..], [Change::SetNfs(b)] if b.id == 10));
        assert_eq!(new.nfs.len(), 1);
        // two networks, and somebody beside them
        let (w, _, new) = taken(vec![share(false, &[NET], &["10.0.0.7"]), share(false, &["10.1.0.0/16"], &[])]);
        assert!(w.all == Level::Change && new.nfs[0].networks == [NET, "10.1.0.0/16"] && new.nfs[0].hosts == ["10.0.0.7"]);
        // everybody
        let (w, _, new) = taken(vec![share(true, &[], &[]), share(false, &[], &["192.168.1.20"])]);
        assert!(w.all == Level::Read && new.nfs.iter().any(|s| s.ro && s.networks == [NET]) && new.nfs.iter().any(|s| s.hosts == ["web.lan"]));
        // one that is off gives nobody anything
        let (w, _, new) = taken(vec![share(true, &[NET], &[]), share(false, &[], &["b.lan"])]);
        assert_eq!((w.writers.len(), new.nfs.len()), (1, 2));
    }

    #[test]
    fn leaves_what_it_cant_take_over() {
        let mut r = demo();
        let d = r.datasets.iter().find(|d| d.name() == "audio").unwrap().clone();
        let mut why = |all: Vec<Nfs>| {
            r.nfs = all.into_iter().map(|s| Nfs { enabled: true, path: format!("/mnt/tank/audio{}", s.path), ..s }).collect();
            take_over(&r, &d, "192.168.1.0/24", |_| None).map(|r| r.unwrap_err())
        };
        assert!(why(vec![share(false, &["192.168.1.0/24"], &[]), share(true, &[], &["a.lan"])]).unwrap().contains("keep that apart"));
        assert!(why(vec![Nfs { security: vec!["KRB5".into()], ..share(true, &[], &[]) }]).unwrap().contains("Kerberos"));
        assert!(why(vec![share(true, &[], &[]), Nfs { path: "/live".into(), ..share(true, &[], &[]) }]).unwrap().starts_with("The folder live in it"));
        assert_eq!(why(vec![]), None);
        // ours are not asked about, and shares that are off are replaced
        let mut r = demo();
        assert!(r.datasets.iter().all(|d| take_over(&r, d, "", |_| None).is_none()));
        r.nfs.iter_mut().for_each(|s| s.enabled = false);
        let d = r.datasets.iter().find(|d| d.name() == "videos").unwrap();
        let all = changes(&r, d, &Wish { nfs: true, all: Level::Read, network: "192.168.1.0/24".into(), ..Wish::of(&r, d) }).unwrap();
        assert!(matches!(&all[..], [Change::DropNfs(1), Change::DropNfs(2), Change::MakeNfs(_)]));
    }
}
