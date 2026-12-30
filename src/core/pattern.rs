//! How the machines are named: the name in Proxmox and the name in DNS, as the user writes them
//! down once. In a pattern * is the application and # the number, such as `vm-*-#` with `*-#.lan`.

use crate::core::ssh::valid_host;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pattern {
    pub proxmox: String,
    pub dns: String,
}

impl Default for Pattern {
    /// Both names are the same.
    fn default() -> Pattern {
        Pattern { proxmox: "*".into(), dns: "*".into() }
    }
}

/// What stands before the *, between it and the #, and after that.
fn split(p: &str) -> Option<(&str, Option<&str>, &str)> {
    let (before, rest) = p.split_once('*')?;
    let (between, after) = match rest.split_once('#') {
        Some((b, a)) => (Some(b), a),
        None => (None, rest),
    };
    let plain = |s: &str| !s.contains(['*', '#']);
    // (a number right after the application could not be told from its name)
    (plain(before) && plain(after) && between.map_or(true, |b| plain(b) && !b.is_empty())).then_some((before, between, after))
}

fn fill(p: &str, app: &str, number: Option<u32>) -> String {
    p.replacen('*', app, 1).replacen('#', &number.map(|n| n.to_string()).unwrap_or_default(), 1)
}

impl Pattern {
    /// What is wrong with it, for the user.
    pub fn problem(&self) -> Option<&'static str> {
        let (Some(p), Some(d)) = (split(&self.proxmox), split(&self.dns)) else {
            return Some("Each needs one *, and may have a # after it with something between them, such as vm-*-#.");
        };
        if p.1.is_some() != d.1.is_some() {
            return Some("Use # in both or in none of them.");
        }
        if !crate::core::create::valid_name(&fill(&self.proxmox, "a", Some(1))) {
            return Some("A name in Proxmox has small letters, digits and - only.");
        }
        (!valid_host(&fill(&self.dns, "a", Some(1))) || self.dns.contains(':')).then_some("The DNS name does not look right. Use one like *-#.lan.")
    }

    pub fn numbered(&self) -> bool {
        self.proxmox.contains('#')
    }

    fn read(&self, proxmox: &str) -> Option<(String, Option<u32>)> {
        let name = proxmox.to_lowercase();
        let (before, between, after) = split(&self.proxmox)?;
        let middle = name.strip_prefix(before)?.strip_suffix(after)?;
        let (app, number) = match between {
            Some(b) => apart(middle, b).map(|(a, n)| (a, Some(n)))?,
            None => (middle, None),
        };
        (!app.is_empty()).then(|| (app.to_string(), number))
    }

    /// The name in DNS of a machine by its name in Proxmox, if that fits.
    pub fn dns_name(&self, proxmox: &str) -> Option<String> {
        let (app, number) = self.read(proxmox)?;
        Some(fill(&self.dns, &app, number)).filter(|n| valid_host(n))
    }

    /// The name in Proxmox for a new machine: what the user typed with the first number that no
    /// other machine has. A number that was typed too stays.
    pub fn new_name(&self, typed: &str, names: &[String]) -> String {
        let typed = typed.trim();
        let between = split(&self.proxmox).and_then(|p| p.1);
        let Some(between) = between.filter(|_| !typed.is_empty()) else { return if typed.is_empty() { String::new() } else { fill(&self.proxmox, typed, None) } };
        if let Some((app, n)) = apart(typed, between) {
            return fill(&self.proxmox, app, Some(n));
        }
        let taken: Vec<u32> = names.iter().filter_map(|n| self.read(n)).filter(|(a, _)| a == typed).filter_map(|(_, n)| n).collect();
        fill(&self.proxmox, typed, (1..).find(|n| !taken.contains(n)))
    }
}

fn apart<'a>(name: &'a str, between: &str) -> Option<(&'a str, u32)> {
    let (app, n) = name.rsplit_once(between)?;
    // (01 is not 1)
    let number: u32 = n.parse().ok().filter(|v: &u32| v.to_string() == n)?;
    (!app.is_empty()).then_some((app, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Pattern {
        Pattern { proxmox: "vm-*-#".into(), dns: "*-#.lan".into() }
    }

    #[test]
    fn dns_names_follow() {
        assert_eq!(p().dns_name("VM-photos-1").as_deref(), Some("photos-1.lan"));
        assert_eq!(p().dns_name("vm-home-assistant-12").as_deref(), Some("home-assistant-12.lan"));
        for no in ["photos-1", "vm-photos", "vm--1", "vm-photos-01", "vm-a b-1", ""] {
            assert_eq!(p().dns_name(no), None, "{no}");
        }
        assert_eq!(Pattern::default().dns_name("files").as_deref(), Some("files"));
        assert_eq!(Pattern { dns: "*.lan".into(), ..Default::default() }.dns_name("files").as_deref(), Some("files.lan"));
    }

    #[test]
    fn the_next_number() {
        let names = ["vm-photos-1", "vm-photos-3", "vm-files-1", "other"].map(String::from);
        assert_eq!(p().new_name(" photos ", &names), "vm-photos-2");
        assert_eq!(p().new_name("music", &names), "vm-music-1");
        assert_eq!(p().new_name("photos-7", &names), "vm-photos-7");
        assert_eq!(p().new_name("", &names), "");
        assert_eq!(Pattern::default().new_name("files", &names), "files");
    }

    #[test]
    fn wrong_patterns() {
        assert_eq!((p().problem(), Pattern::default().problem()), (None, None));
        for (a, b) in [("", "*"), ("*", "x"), ("**", "*"), ("*-#", "*"), ("*#", "*#"), ("A *", "*"), ("#-*", "#-*"), ("*", "* x")] {
            assert!(Pattern { proxmox: a.into(), dns: b.into() }.problem().is_some(), "{a} {b}");
        }
    }
}
