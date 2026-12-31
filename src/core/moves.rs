//! The shares that each server had, also after they are gone, and what becomes of the old ones on
//! all servers at once.

use crate::core::settings::NasShare;
use crate::core::ubuntu::{folder_for, Mount, MountState, Share};
use serde::{Deserialize, Serialize};

/// A share that a server has or had in fstab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Kept {
    /// user@host
    pub server: String,
    /// As in fstab, but with plain spaces: nas:/mnt/tank/videos
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

/// Writes down what a server mounts now. Nothing goes from the list by this. True if it is new.
pub fn keep(list: &mut Vec<Kept>, server: &str, mounts: &[Mount]) -> bool {
    let before = list.clone();
    for m in mounts.iter().filter(|m| m.kind.starts_with("nfs")) {
        let new = Kept { server: server.into(), source: plain(&m.source), target: m.target.clone(), read_only: m.read_only };
        match list.iter_mut().find(|k| k.server == server && k.target == new.target && k.source == new.source) {
            Some(k) => *k = new,
            None => list.push(new),
        }
    }
    *list != before
}

fn plain(s: &str) -> String {
    s.replace(r"\040", " ")
}

/// How it is on its server now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Now {
    /// It is in fstab, but does not answer or is not mounted.
    Dead,
    /// It works, but no connected TrueNAS has it.
    Strange,
    /// It was taken off, and nothing else is at its folder.
    Off,
    /// The server did not say yet.
    Unknown,
}

/// None: it needs nothing. `mounts` is what the server said last, `known` whether a connected
/// TrueNAS has a share.
pub fn now(k: &Kept, mounts: Option<&[Mount]>, known: impl Fn(&Mount) -> bool) -> Option<Now> {
    let Some(all) = mounts else { return Some(Now::Unknown) };
    match all.iter().find(|m| m.target == k.target) {
        None => Some(Now::Off),
        // (another one took its place)
        Some(m) if plain(&m.source) != k.source => None,
        Some(m) if m.state != MountState::Mounted => Some(Now::Dead),
        Some(m) => (!known(m)).then_some(Now::Strange),
    }
}

/// One old share, with the servers that have or had it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Old {
    pub source: String,
    pub on: Vec<(Kept, Now)>,
}

pub fn old(list: Vec<(Kept, Now)>) -> Vec<Old> {
    let mut out: Vec<Old> = vec![];
    for (k, n) in list {
        match out.iter_mut().find(|o| o.source == k.source) {
            Some(o) => o.on.push((k, n)),
            None => out.push(Old { source: k.source.clone(), on: vec![(k, n)] }),
        }
    }
    out.iter_mut().for_each(|o| o.on.sort_by(|a, b| a.0.server.cmp(&b.0.server)));
    out.sort_by_key(|o| o.source.to_lowercase());
    out
}

/// The dataset with the most folders at the end of its path that are the same, whatever the pool
/// is called. None if there is none, or more than one.
pub fn fits(source: &str, all: &[NasShare]) -> Option<usize> {
    let parts = |p: &str| p.trim_matches('/').to_lowercase().split('/').rev().map(str::to_string).collect::<Vec<_>>();
    let mine = parts(source.split_once(":/")?.1);
    let same = |s: &NasShare| parts(&s.path).iter().zip(&mine).take_while(|(a, b)| a == b).count();
    let best = all.iter().map(same).max().filter(|n| *n > 0)?;
    let mut which = all.iter().enumerate().filter(|(_, s)| same(s) == best);
    which.next().filter(|_| which.next().is_none()).map(|w| w.0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Leave,
    Remove,
    To(NasShare),
}

/// What to do on one server, one after another. The next only if the one before worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Remove(String),
    Replace(String, Share),
    Add(Share),
}

/// `used`: the folders in /mnt that the server has shares at. `rename`: a new folder with the name
/// of the dataset; that is made first, so the old one stays if the new one can't be opened.
pub fn steps(k: &Kept, now: Now, c: &Choice, rename: bool, used: &[String]) -> Vec<Do> {
    let s = match c {
        Choice::Leave => return vec![],
        Choice::Remove if now == Now::Off => return vec![],
        Choice::Remove => return vec![Do::Remove(k.target.clone())],
        Choice::To(s) => s,
    };
    let is_used = |n: &str| used.iter().any(|t| *t == format!("/mnt/{n}"));
    let old = k.target.strip_prefix("/mnt/").filter(|n| !n.contains('/')).unwrap_or_default();
    let share = |name: String| Share { server: s.server.clone(), path: s.path.clone(), name, read_only: k.read_only };
    let new = folder_for(&s.name, |n| n != old && is_used(n));
    match now {
        Now::Off if rename || old.is_empty() || !share(old.into()).problem().unwrap_or_default().is_empty() => vec![Do::Add(share(folder_for(&s.name, is_used)))],
        Now::Off => vec![Do::Add(share(old.into()))],
        _ if rename && new != old => vec![Do::Add(share(new)), Do::Remove(k.target.clone())],
        _ => vec![Do::Replace(k.target.clone(), share("x".into()))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ubuntu::mounts;

    fn kept(server: &str, source: &str, target: &str) -> Kept {
        Kept { server: server.into(), source: source.into(), target: target.into(), read_only: true }
    }

    fn set(path: &str) -> NasShare {
        NasShare { server: "new.lan".into(), path: path.into(), name: path.rsplit('/').next().unwrap().into() }
    }

    #[test]
    fn the_list_outlives_the_shares() {
        let mut list = vec![];
        let first = mounts("nas:/mnt/a/my\\040films /mnt/films nfs ro 0 0\nnas:/mnt/a/b /mnt/b nfs rw 0 0\n");
        assert!(keep(&mut list, "alex@web", &first) && !keep(&mut list, "alex@web", &first));
        assert!(!keep(&mut list, "alex@web", &[]));
        assert_eq!((list.len(), &list[0]), (2, &kept("alex@web", "nas:/mnt/a/my films", "/mnt/films")));
        // the same folder with another share is one more
        assert!(keep(&mut list, "alex@web", &mounts("new:/mnt/c/b /mnt/b nfs rw 0 0\n")));
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn knows_what_needs_a_look() {
        let k = kept("web", "nas:/mnt/a/b", "/mnt/b");
        let mut all = mounts("nas:/mnt/a/b /mnt/b nfs rw 0 0\n");
        assert_eq!(now(&k, None, |_| true), Some(Now::Unknown));
        assert_eq!(now(&k, Some(&[]), |_| true), Some(Now::Off));
        // also when the new NAS has the name of the old one, and a dataset at the same path
        assert_eq!(now(&k, Some(&all), |_| true), Some(Now::Dead));
        all[0].state = MountState::Mounted;
        assert_eq!((now(&k, Some(&all), |_| true), now(&k, Some(&all), |_| false)), (None, Some(Now::Strange)));
        assert_eq!(now(&k, Some(&mounts("new:/x /mnt/b nfs rw 0 0\n")), |_| true), None);
    }

    #[test]
    fn finds_the_dataset_that_fits() {
        let all = [set("/mnt/tank/media/Films"), set("/mnt/tank/kids/films"), set("/mnt/tank/books")];
        assert_eq!(fits("old:/mnt/vol1/media/films", &all), Some(0));
        assert_eq!(fits("old:/mnt/vol1/films", &all), None);
        assert_eq!((fits("old:/mnt/vol1/books", &all), fits("old:/mnt/x", &all), fits("books", &all)), (Some(2), None, None));
    }

    #[test]
    fn a_new_folder_comes_before_the_old_one_goes() {
        let (k, to) = (kept("web", "old:/mnt/v/films", "/mnt/movies"), Choice::To(set("/mnt/tank/films")));
        let used = ["/mnt/movies".to_string()];
        assert!(matches!(&steps(&k, Now::Dead, &to, false, &used)[..], [Do::Replace(t, s)] if t == "/mnt/movies" && s.read_only));
        assert!(matches!(&steps(&k, Now::Dead, &to, true, &used)[..], [Do::Add(s), Do::Remove(t)] if s.name == "films" && t == "/mnt/movies"));
        // the name is right already
        let same = Kept { target: "/mnt/films".into(), ..k.clone() };
        assert!(matches!(&steps(&same, Now::Dead, &to, true, &["/mnt/films".to_string()])[..], [Do::Replace(..)]));
        assert!(matches!(&steps(&k, Now::Off, &to, false, &[])[..], [Do::Add(s)] if s.name == "movies"));
        assert!(steps(&k, Now::Off, &Choice::Remove, false, &[]).is_empty() && steps(&k, Now::Dead, &Choice::Leave, true, &used).is_empty());
        assert_eq!(steps(&k, Now::Dead, &Choice::Remove, true, &used), [Do::Remove("/mnt/movies".into())]);
    }
}
