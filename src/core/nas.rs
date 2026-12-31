//! The shares of a TrueNAS: what there is of each dataset, what the user wants, and the changes
//! from one to the other. TrueNAS Scale 25.04 and later.

use serde::Deserialize;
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct Nfs {
    pub id: i64,
    pub path: String,
    pub enabled: bool,
    pub ro: bool,
    pub networks: Vec<String>,
    pub hosts: Vec<String>,
    pub maproot_user: Option<String>,
    pub mapall_user: Option<String>,
    pub mapall_group: Option<String>,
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
}

impl Dataset {
    /// The last part of its name.
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or_default()
    }

    /// Not a whole pool, and not one that TrueNAS made for itself.
    pub fn is_ours(&self) -> bool {
        self.id.contains('/') && !self.id.split('/').any(|p| p.starts_with('.') || p == "ix-apps" || p == "ix-applications" || p == "ix-virt")
    }
}

/// Everything that is read of a NAS at once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    pub version: String,
    pub datasets: Vec<Dataset>,
    pub smb: Vec<Smb>,
    pub nfs: Vec<Nfs>,
    /// The services that run, such as "nfs".
    pub on: Vec<String>,
    pub people: Vec<Person>,
    pub pools: Vec<String>,
    /// The public keys of the user that this signs in as, one on each line.
    pub keys: String,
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

/// Whether the same key is among some, whatever comment it has.
pub fn has_key(keys: &str, key: &str) -> bool {
    let bare = |k: &str| k.split_whitespace().nth(1).map(String::from);
    bare(key).is_some_and(|k| keys.lines().any(|l| l.split_whitespace().any(|p| p == k)))
}

/// The NFS shares of a dataset, as this app makes them: one for the network, and one more for the
/// servers that may change files when the network may only read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Access {
    /// The share for everybody in its networks.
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

    pub fn is_nfs(&self, d: &Dataset) -> bool {
        self.nfs_of(d).iter().any(|s| s.enabled)
    }

    /// Shares of folders inside it that are not a dataset themselves.
    pub fn inside(&self, d: &Dataset) -> Vec<String> {
        let own = |p: &str| self.datasets.iter().filter(|x| !x.path.is_empty() && (p == x.path || p.starts_with(&format!("{}/", x.path)))).max_by_key(|x| x.path.len());
        let mut all: Vec<String> = self.smb.iter().map(|s| (&s.path, "SMB")).chain(self.nfs.iter().map(|s| (&s.path, "NFS"))).filter(|(p, _)| p.trim_end_matches('/') != d.path && own(p) == Some(d)).map(|(p, how)| format!("{} by {how}", p[d.path.len()..].trim_matches('/'))).collect();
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
    /// Everybody in the network may change files, not only read.
    pub all_write: bool,
    /// The servers, by their names in DNS, that may.
    pub writers: Vec<String>,
    /// The network for a new share, such as 192.168.1.0/24.
    pub network: String,
    /// Whom the files written by NFS belong to: a user and its group. None: the user on the server.
    pub owner: Option<(String, String)>,
}

impl Wish {
    /// What there is now.
    pub fn of(r: &Reading, d: &Dataset) -> Wish {
        let a = r.access(d).unwrap_or_default();
        let any = a.wide.as_ref().or(a.named.as_ref());
        Wish {
            smb: r.smb_of(d).is_some_and(|s| s.enabled),
            nfs: r.is_nfs(d),
            all_write: a.wide.as_ref().is_some_and(|w| !w.ro),
            writers: a.named.as_ref().map(|n| n.hosts.clone()).unwrap_or_default(),
            network: a.wide.as_ref().and_then(|w| w.networks.first().cloned()).unwrap_or_default(),
            owner: any.and_then(|n| Some((n.mapall_user.clone().filter(|u| !u.is_empty())?, n.mapall_group.clone().unwrap_or_default()))),
        }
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
}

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
        (None, true) => {
            if *w != (Wish { smb: w.smb, ..Wish::of(r, d) }) {
                return Err("The NFS shares of this dataset were made in another way. Change them on the web page of the TrueNAS.");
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
        out.push(Change::Grant { path: d.path.clone(), user: user.clone(), group: group.clone(), write: w.all_write || !w.writers.is_empty() });
    }
    Ok(out)
}

fn nfs(d: &Dataset, a: Access, w: &Wish) -> Result<Vec<Change>, &'static str> {
    let owned = |s: Nfs| match &w.owner {
        // (TrueNAS takes only one of the two)
        Some((u, g)) => Nfs { mapall_user: Some(u.clone()), mapall_group: Some(g.clone()).filter(|g| !g.is_empty()), maproot_user: None, ..s },
        None if s.mapall_user.as_ref().is_some_and(|u| !u.is_empty()) => Nfs { mapall_user: None, mapall_group: None, ..s },
        None => s,
    };
    let mut writers = w.writers.clone();
    writers.sort();
    writers.dedup();
    let wide = match &a.wide {
        Some(s) => owned(Nfs { ro: !w.all_write, ..s.clone() }),
        None => {
            if network(&w.network).is_none() {
                return Err("Type the network of the servers first, such as 192.168.1.0/24.");
            }
            owned(Nfs { path: d.path.clone(), enabled: true, ro: !w.all_write, networks: vec![w.network.clone()], ..Default::default() })
        }
    };
    let mut out = vec![];
    // a server may be in one of them only: first out of the one, then into the other
    let named = (!w.all_write && !writers.is_empty()).then(|| owned(Nfs { path: d.path.clone(), enabled: true, hosts: writers, ..a.named.clone().unwrap_or_default() }));
    if let (Some(old), None) = (&a.named, &named) {
        out.push(Change::DropNfs(old.id));
    }
    match &a.wide {
        None => out.push(Change::MakeNfs(wide)),
        Some(old) if *old != wide => out.push(Change::SetNfs(wide)),
        _ => {}
    }
    match (&a.named, named) {
        (None, Some(n)) => out.push(Change::MakeNfs(n)),
        (Some(old), Some(n)) if !same(old, &n) => out.push(Change::SetNfs(n)),
        _ => {}
    }
    Ok(out)
}

fn same(a: &Nfs, b: &Nfs) -> bool {
    let sorted = |s: &Nfs| {
        let mut h = s.hosts.clone();
        h.sort();
        Nfs { hosts: h, ..s.clone() }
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
                (n, h) => n.iter().chain(h).cloned().collect::<Vec<_>>().join(", "),
            };
            let files = match s.mapall_user.as_deref() {
                Some(u) if !u.is_empty() => format!(". Files belong to {u}"),
                _ => String::new(),
            };
            format!("{} for {whom}{files}", if s.ro { "Read only" } else { "Read and change" })
        };
        match self {
            Change::MakeSmb { name, .. } => ("Share It by SMB".into(), format!("As {name}")),
            Change::EnableSmb(_) => ("Turn the SMB Share On".into(), String::new()),
            Change::Purpose(_, p) if *p == TOGETHER => ("Set the SMB Share to Multi-Protocol".into(), "Because NFS is on too. Open files close for a moment".into()),
            Change::Purpose(..) => ("Set the SMB Share to Its Default Kind".into(), "Because NFS is off. Open files close for a moment".into()),
            Change::DropSmb(_) => ("Remove the SMB Share".into(), "The files stay".into()),
            Change::MakeNfs(s) => ("Share It by NFS".into(), who(s)),
            Change::SetNfs(s) => ("Change the NFS Share".into(), who(s)),
            Change::DropNfs(_) => ("Remove an NFS Share".into(), "The files stay. Servers that have it mounted lose it".into()),
            Change::MakeUser(_) => ("Make a User for the Servers".into(), format!("Named {SERVERS}. All servers use it by NFS, and nobody can sign in with it")),
            Change::Grant { write, .. } => (format!("Let the Servers {} the Files", if *write { "Read and Change" } else { "Read" }), "Where they can't yet. It counts for the files that are there now, too".into()),
            Change::Run(s) => (format!("Turn On {}", if *s == "nfs" { "NFS" } else { "SMB" }), "The service, now and at each start of the TrueNAS".into()),
        }
    }
}

/// Made-up NAS for `--demo` and for pictures.
pub fn demo() -> Reading {
    let d = |name: &str, gb: u64| Dataset { id: format!("tank/{name}"), path: format!("/mnt/tank/{name}"), used: gb << 30, locked: false };
    let smb = |id, name: &str, purpose: &str| Smb { id, name: name.into(), path: format!("/mnt/tank/{name}"), purpose: purpose.into(), enabled: true };
    let nfs = |id, name: &str| Nfs { id, path: format!("/mnt/tank/{name}"), enabled: true, ro: true, networks: vec!["192.168.1.0/24".into()], mapall_user: Some("media".into()), mapall_group: Some("media".into()), ..Default::default() };
    Reading {
        version: "25.10".into(),
        datasets: vec![d("apps", 32), d("archive", 1434), d("audio", 86), d("photos", 640), d("videos", 2150)],
        smb: vec![smb(1, "videos", TOGETHER), smb(2, "photos", ALONE)],
        nfs: vec![nfs(1, "videos"), Nfs { ro: false, networks: vec![], hosts: vec!["media-server.home.arpa".into()], ..nfs(2, "videos") }, nfs(3, "archive")],
        on: vec!["cifs".into(), "nfs".into()],
        pools: vec!["tank".into()],
        keys: String::new(),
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
        Change::Grant { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(r: &Reading, name: &str, edit: impl Fn(&mut Wish)) -> (Vec<Change>, Reading) {
        let d = r.datasets.iter().find(|d| d.name() == name).unwrap();
        let mut w = Wish::of(r, d);
        edit(&mut w);
        let all = changes(r, d, &w).unwrap();
        let mut new = r.clone();
        all.iter().for_each(|c| made_up(&mut new, c));
        // once is enough
        let mut again = Wish::of(&new, d);
        again.network = w.network.clone();
        w.writers.sort();
        if w.all_write || !w.nfs {
            w.writers.clear();
        }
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
        let (all, _) = after(&r, "videos", |w| w.all_write = true);
        assert!(matches!(&all[..], [Change::DropNfs(2), Change::SetNfs(s), Change::Grant { write: true, .. }] if !s.ro));
    }

    #[test]
    fn makes_the_user_for_the_servers_once() {
        let mut r = demo();
        r.nfs.clear();
        let want = |w: &mut Wish| {
            (w.nfs, w.network) = (true, "192.168.1.0/24".into());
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
        assert!(changes(&r, d, &Wish { all_write: true, ..w.clone() }).is_err());
        assert!(changes(&r, d, &Wish { smb: false, ..w }).is_ok());
        // a kind that was picked in TrueNAS is kept, and so are the networks and root of an old share
        r.smb[1].purpose = "LEGACY_SHARE".into();
        r.nfs = vec![Nfs { id: 4, path: "/mnt/tank/photos".into(), enabled: true, maproot_user: Some("root".into()), networks: vec!["10.0.0.0/8".into(), "192.168.0.0/16".into()], ..Default::default() }];
        let (all, new) = after(&r, "photos", |w| w.all_write = false);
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
        assert!(changes(&r, &d, &Wish { nfs: true, ..Default::default() }).is_err());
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
        assert_eq!(network_of([192, 168, 7, 9].into()), "192.168.7.0/24");
    }
}
