//! The settings that are lists: the one schedule for everything, and the notifications.

use super::copies::{Op, Said};
use super::sheets::{Task, Who};
use super::*;
use crawlspace::core::board::{self, Schedule};
use crawlspace::core::copies::Copy;
use crawlspace::core::sheet::Sheet;
use crawlspace::core::watch::{Notify, LIMITS, NOTIFY};

/// What is not on the schedule.
#[derive(Default)]
struct Other {
    /// The TrueNAS and the dataset.
    sets: Vec<(String, String)>,
    copies: Vec<(String, Copy)>,
    /// With the storage.
    machines: Vec<(Who, String)>,
    /// Some of it keeps its snapshots for longer.
    longer: bool,
}

impl App {
    fn other(&self) -> Other {
        let n = &self.settings.night;
        let mut o = Other::default();
        for (a, r) in self.nas.readings() {
            for s in r.nights.iter().filter(|s| (s.hour, s.days) != (n.hour, n.days)) {
                o.longer |= s.days > n.days;
                o.sets.push((a.clone(), s.dataset.clone()));
            }
            for c in &r.copies {
                if let Some(t) = c.task.as_ref().filter(|t| (t.hour, t.days) != (n.hour, n.days)) {
                    o.longer |= t.days > n.days;
                    o.copies.push((a.clone(), c.clone()));
                }
            }
        }
        for h in machines::shown(&self.hosts).filter(|h| self.demo || self.root.get(&h.id) == Some(&ssh::Root::All)) {
            let Some(Ok(b)) = self.backups.boards.get(&h.id) else { continue };
            let at = format!("{:02}:30", n.hour);
            for p in b.plans.iter().filter(|p| p.ours && (p.when != at || p.days != Some(n.days))) {
                o.longer |= p.days.is_none_or(|d| d > n.days);
                o.machines.extend(h.reading.machines.iter().filter(|m| p.has(m.vmid)).map(|m| ((h.id.clone(), m.vmid), p.storage.clone())));
            }
        }
        o
    }

    pub(super) fn schedule_page(&self) -> Sheet {
        let (n, o) = (&self.settings.night, self.other());
        let old = machines::shown(&self.hosts).filter(|h| !self.demo && self.root.get(&h.id).is_some_and(|r| *r != ssh::Root::All)).map(|h| h.name.clone()).collect();
        let before = self.settings.keep_versions.is_some_and(|d| d != n.days);
        Sheet { lines: board::schedule(&Schedule { night: n, weekly: &self.settings.weekly, snapshots: !self.settings.no_snapshots, other: (o.sets.len() + o.copies.len(), o.machines.len(), o.longer), before, old, busy: self.nas.is_busy() }), ..Default::default() }
    }

    pub(super) fn notifications_page(&self) -> Sheet {
        Sheet { lines: board::notifications(&self.settings.warn, self.settings.clear_after.unwrap_or(90), &self.dismissed_items()), ..Default::default() }
    }

    /// Puts everything on the schedule.
    fn use_for_all(&mut self, o: Other) {
        self.settings.keep_versions = None;
        self.save();
        let n = self.settings.night.clone();
        let mut ops: Vec<Op> = o.sets.into_iter().map(|(nas, id)| Op::Nightly(nas, id, true)).collect();
        ops.extend(o.copies.into_iter().map(|(on, c)| Op::Change(on, c)));
        if !ops.is_empty() {
            self.do_all(ops, Said { title: "Changed the Schedule of Snapshots and Backups".into(), on: format!("{:02}:00, {} days", n.hour, n.days), ..Default::default() });
        }
        for (who, store) in o.machines {
            if self.demo {
                self.demo_plan(&who, Some(&store));
            }
            self.start_task(&who, Task::Nightly(Some(store)));
        }
    }

    pub(super) fn schedule_act(&mut self, key: &str, _word: &str) {
        match key {
            "night other" => {
                let o = self.other();
                self.use_for_all(o);
            }
            "night old" => self.visit(2),
            _ => {}
        }
    }

    pub(super) fn settings_picked(&mut self, key: &str, i: usize) {
        // (what follows the schedule goes along with it)
        let apart = if matches!(key, "night hour" | "night days") { Some(self.other()) } else { None };
        let (n, w) = (&mut self.settings.night, &mut self.settings.weekly);
        match key {
            "night hour" => n.hour = i.min(23) as u32,
            "night days" => n.days = board::stays(n.days).get(i).copied().unwrap_or(n.days),
            "night datasets" => n.datasets = i == 0,
            "night machines" => n.machines = i == 0,
            "week day" => w.day = i.min(6) as u32,
            "week hour" => w.hour = i.min(23) as u32,
            "month scrub" => {
                n.scrub = board::SCRUBS.get(i).and_then(|s| s.0);
                self.plan_scrubs();
            }
            "notify about" => {
                let was = self.settings.warn.about;
                self.settings.warn.about = NOTIFY.get(i).map_or(was, |n| n.0);
                // (what was quiet until now is news)
                if was == Notify::Nothing && self.settings.warn.about != was {
                    self.settings.warned.clear();
                }
            }
            "notify limit" => self.settings.warn.limit = LIMITS.get(i).copied().unwrap_or(80),
            "notify clear" => {
                let days = board::CLEAR.get(i).map_or(90, |c| c.0);
                self.settings.clear_after = Some(days);
                if self.sheets.history.clear_after(days, chrono::Utc::now().timestamp()) {
                    self.save_history();
                }
            }
            _ => return,
        }
        self.save();
        if key.starts_with("week") {
            self.weekly_changed();
        }
        if key.starts_with("notify") {
            self.warn("");
        }
        if let Some(was) = apart {
            let now = self.other();
            // (not when something would be deleted, or was on its own before: then the page asks)
            if was.sets.is_empty() && was.copies.is_empty() && was.machines.is_empty() && !now.longer && !self.nas.is_busy() && self.settings.keep_versions.is_none() {
                self.use_for_all(now);
            }
        }
    }

    pub(super) fn settings_switched(&mut self, key: &str, on: bool) {
        match key {
            "week on" => self.settings.weekly.on = on,
            "week restart" => self.settings.weekly.restart = on,
            "week snapshot" => self.settings.no_snapshots = !on,
            "notify quiet" => self.settings.warn.quiet = on,
            _ => return,
        }
        if key == "week on" {
            self.weekly_changed();
        }
        self.save();
    }

    /// Tells every TrueNAS on which day its pools are scrubbed.
    fn plan_scrubs(&mut self) {
        let Some(day) = self.settings.night.scrub.filter(|_| !self.demo) else { return };
        for (address, o) in &self.nas.list {
            let (client, address) = (o.client.clone(), address.clone());
            self.rt.spawn(async move {
                let r = client.plan_scrubs(day).await;
                sheets::done(sheets::Done::Scrubs(address, r));
            });
        }
    }
}
