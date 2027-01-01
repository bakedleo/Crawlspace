//! What Crawlspace did, for the page Activity. In a file of its own, as it grows with use.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// How many are kept.
const KEPT: usize = 400;

/// What it was about, for its symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum About {
    #[default]
    Machine,
    Updates,
    Share,
    Access,
    Backup,
    App,
    Disk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Event {
    /// In seconds.
    pub at: i64,
    pub about: About,
    pub title: String,
    /// The server.
    pub on: String,
    /// How long it took, in seconds. 0: not known.
    pub took: i64,
    /// What there is to read about it.
    pub text: String,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct History {
    /// The newest last.
    pub events: Vec<Event>,
}

impl History {
    /// One that can't be read is no reason to do nothing: it begins anew.
    pub fn load(path: &Path) -> History {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string(self)?)?;
        std::fs::rename(&new, path)
    }

    pub fn add(&mut self, e: Event) {
        self.events.push(e);
        let extra = self.events.len().saturating_sub(KEPT);
        self.events.drain(..extra);
    }

    /// Only those of so many days. 0: all.
    pub fn clear_after(&mut self, days: u32, now: i64) -> bool {
        let n = self.events.len();
        self.events.retain(|e| days == 0 || e.at > now - days as i64 * 86_400);
        n != self.events.len()
    }

    /// The newest first.
    pub fn latest(&self, n: usize) -> impl Iterator<Item = &Event> {
        self.events.iter().rev().take(n)
    }
}

/// What the demo shows.
pub fn demo(now: i64) -> History {
    let e = |ago: i64, about, title: &str, on: &str, took, text: &str| Event { at: now - ago, about, title: title.into(), on: on.into(), took, text: text.into(), failed: false };
    History {
        events: vec![
            e(27 * 3600, About::Share, "/mnt/videos mounted", "web", 3, ""),
            e(26 * 3600, About::Access, "Permissions of archive reset", "truenas-1", 360, "alex can change it, sam can read it."),
            Event { failed: true, ..e(19 * 3600, About::App, "Update of uptime-kuma", "monitoring", 42, "The new image did not start, so the one before runs again.") },
            e(6 * 3600, About::Updates, "23 packages updated", "media-server", 250, "23 packages updated, 1 new."),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_keeps_the_newest() {
        let mut h = History::default();
        for i in 0..KEPT as i64 + 5 {
            h.add(Event { at: i, title: i.to_string(), ..Default::default() });
        }
        assert_eq!((h.events.len(), h.events[0].at, h.latest(2).map(|e| e.at).collect::<Vec<_>>()), (KEPT, 5, vec![404, 403]));
        let file = std::env::temp_dir().join(format!("crawlspace-history-{}.json", std::process::id()));
        h.save(&file).unwrap();
        let mut few = h.clone();
        assert!(!few.clear_after(0, 86_400 * 9) && few.clear_after(1, 86_400 + 400) && few.events.len() == 4);
        assert_eq!(History::load(&file), h);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(History::load(&file), History::default());
        std::fs::remove_file(file).unwrap();
    }
}
