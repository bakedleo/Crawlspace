//! What Crawlspace keeps an eye on: space on pools and drives, and shares that servers should have
//! mounted. Each problem is told once, when it begins.

use super::machines::size;
use super::ubuntu::{Mount, MountState};
use serde::{Deserialize, Serialize};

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

/// What the user wants to be warned about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Warn {
    pub space: bool,
    /// In percent.
    pub limit: u32,
    pub shares: bool,
    pub backups: bool,
}

impl Default for Warn {
    fn default() -> Warn {
        Warn { space: true, limit: 80, shares: true, backups: true }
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

/// One thing that is watched, as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The same for the same thing at any time.
    pub key: String,
    pub state: State,
    pub title: String,
    pub text: String,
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
    if !w.space || s.total == 0 {
        return None;
    }
    let p = s.percent();
    // (without the gap, one file more or less would warn again and again)
    let state = if p >= w.limit { State::Bad } else if p + 3 > w.limit { State::Near } else { State::Fine };
    let left = format!("{} of {} are free", s.free(), size(s.total));
    let (title, text) = match kind {
        Kind::Pool => (format!("{} on {on} Is {p}% Full", s.name), format!("{left}. Delete files or old snapshots, or make the pool larger on the web page of the TrueNAS.")),
        Kind::Drive => (format!("{on} Has a Drive That Is {p}% Full"), format!("At {}, {left}. Delete files there, or give the machine a larger disk in Proxmox.", s.name)),
        Kind::Storage => (format!("{} on {on} Is {p}% Full", s.name), format!("{left}. When it is full, its virtual machines stop. Move or delete disks in Proxmox.")),
    };
    Some(Item { key: format!("space {on} {}", s.name), state, title, text })
}

/// The shares of a server.
pub fn share(on: &str, m: &Mount, w: &Warn) -> Option<Item> {
    if !w.shares || m.by_hand {
        return None;
    }
    let at = m.target.replace(r"\040", " ");
    let from = m.source.replace(r"\040", " ");
    let (state, text) = match m.state {
        MountState::Mounted => (State::Fine, String::new()),
        MountState::NotMounted => (State::Bad, format!("{at} should show {from}. Open {on} on the Ubuntu Servers page and press Mount.")),
        MountState::NoAnswer => (State::Bad, format!("{at} shows {from}, which does not answer. Check that the NAS is on and still lets this server in.")),
    };
    Some(Item { key: format!("share {on} {at}"), state, title: format!("{on} Lost a Share"), text })
}

/// Which of them to tell about now. `told` is what was told before, and `missing` which shares were
/// away the last time: a server or a NAS that restarts is no news.
pub fn news(told: &mut Vec<String>, missing: &mut Vec<String>, now: &[Item]) -> Vec<Item> {
    let mut out = vec![];
    for i in now {
        let known = told.contains(&i.key);
        match i.state {
            State::Bad if known => {}
            State::Bad if i.key.starts_with("share ") && !missing.contains(&i.key) => missing.push(i.key.clone()),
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

/// One message for all of it.
pub fn message(all: &[Item]) -> Option<(String, String)> {
    match all {
        [] => None,
        [one] => Some((one.title.clone(), one.text.clone())),
        more => Some((format!("{} Warnings", more.len()), more.iter().map(|i| i.title.clone()).collect::<Vec<_>>().join("\n"))),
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
        assert_eq!(at(80, &w), ["tank on nas Is 80% Full"]);
        for used in [81, 85, 79, 78, 80] {
            assert!(at(used, &w).is_empty(), "{used}");
        }
        assert!(at(70, &w).is_empty());
        assert_eq!(at(82, &w).len(), 1);
        // (nothing is known about it now, which is not the same as fine)
        assert!(at(99, &Warn { space: false, ..w.clone() }).is_empty() && at(99, &w).is_empty());
        let one = space(Kind::Pool, "nas", &Space { name: "tank".into(), used: 90 << 30, total: 100 << 30 }, &w).unwrap();
        assert!(one.text.starts_with("10 GB of 100 GB are free."), "{}", one.text);
    }

    #[test]
    fn a_share_is_told_when_it_stays_away() {
        let (mut told, mut missing) = (vec![], vec![]);
        let mut m = mounts("nas:/a /mnt/a nfs defaults 0 0\nnas:/b /mnt/b nfs noauto 0 0\nnas:/c /mnt/c nfs noauto,x-systemd.automount 0 0\n");
        assert_eq!(m.iter().map(|m| m.by_hand).collect::<Vec<_>>(), [false, true, false]);
        let mut now = |m: &[Mount]| {
            let all: Vec<Item> = m.iter().filter_map(|m| share("web", m, &Warn::default())).collect();
            news(&mut told, &mut missing, &all).len()
        };
        assert_eq!((now(&m), now(&m), now(&m)), (0, 2, 0));
        m.iter_mut().for_each(|m| m.state = MountState::Mounted);
        assert_eq!(now(&m), 0);
        m.iter_mut().for_each(|m| m.state = MountState::NoAnswer);
        assert_eq!((now(&m), now(&m)), (0, 2));
    }

    #[test]
    fn several_are_one_message() {
        let i = |n: &str| Item { key: n.into(), state: State::Bad, title: n.into(), text: "x".into() };
        assert_eq!(message(&[]), None);
        assert_eq!(message(&[i("A")]), Some(("A".into(), "x".into())));
        assert_eq!(message(&[i("A"), i("B")]), Some(("2 Warnings".into(), "A\nB".into())));
    }
}
