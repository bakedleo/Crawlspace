//! The Ubuntu servers among the machines: which there are, what is known of each, and the jobs on
//! them.

use super::*;
use crate::{AppRow, Apps, AwayRow, BulkRow, DifferenceRow, ServerRow, Servers, ShareChoice, ShareRow, SourceRow};
use crawlspace::core::apps::{Kind, Power, State};
use crawlspace::core::settings::{NasShare, Server};
use crawlspace::core::ubuntu::{folder_for, summary as ubuntu_summary, MountState, Report, Share};
use std::collections::BTreeSet;
use crawlspace::core::work::{Progress, Work};
use crawlspace::net::ubuntu::{self, Around, Job, Machine, Told};

/// The id of the servers that the user added, in place of a Proxmox connection's.
pub const OWN: &str = "own";

/// The last one in the list of shares.
const OTHER_NAS: &str = "Another NAS, to type";

/// What is known of a server.
#[derive(Default)]
pub struct Care {
    report: Option<Report>,
    /// When it was checked.
    at: Option<chrono::DateTime<chrono::Local>>,
    busy: Option<String>,
    /// How far the updates or the upgrade are that run now.
    doing: Option<Progress>,
    problem: String,
    /// It is only checked, which an app can start and stop meanwhile.
    checking: bool,
    /// What is done with one of its apps, in words.
    app: Option<(Job, String)>,
    /// Goes up with each job on an app, and what it was when the other job or the look at the apps
    /// that still runs began: an older answer does not count over what the job found.
    turn: u32,
    began: u32,
    looking: Option<u32>,
    /// It did not answer at the last look at its apps.
    silent: bool,
}

impl Care {
    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some() || self.app.is_some()
    }

    /// One of its apps can be started or stopped now.
    fn lets_apps(&self) -> bool {
        self.app.is_none() && (self.busy.is_none() || self.checking)
    }

    pub fn problem(&self) -> &str {
        &self.problem
    }

    /// What it does now.
    pub fn step(&self) -> Option<String> {
        self.app.as_ref().map(|a| a.1.clone()).or(self.busy.clone())
    }

    /// It takes no SSH, or does not let go of a share.
    pub fn is_stuck(&self) -> bool {
        !self.is_busy() && [None, Some(47)].iter().any(|c| self.problem == crawlspace::core::ubuntu::why(*c))
    }
}

pub enum News {
    Busy(Told),
    /// What the job on an app does now.
    AppStep(String),
    Done(Job, Result<(), String>, Option<Box<Report>>),
    /// What a comparison of the open share with this one found.
    Compared(String, Result<(String, bool), String>),
    /// The apps as they are now, if the server said.
    Apps(Option<Vec<crawlspace::core::apps::App>>),
}

/// An Ubuntu server: where it comes from, its name, and user@host.
pub struct One {
    pub id: String,
    pub vmid: u32,
    pub name: String,
    pub target: String,
    /// Which machine it is, or empty.
    pub place: String,
}

impl App {
    pub fn servers(&self) -> Vec<One> {
        let mut out = vec![];
        for h in machines::shown(&self.hosts) {
            for m in h.reading.machines.iter().filter(|m| m.can_ssh() && m.is_ubuntu() && !m.is_nas()) {
                out.extend(self.target(&h.id, m.vmid).map(|target| One { id: h.id.clone(), vmid: m.vmid, name: m.name.clone(), place: m.place(), target }));
            }
        }
        for (i, s) in self.settings.servers.iter().enumerate() {
            out.extend(self.target(OWN, i as u32).map(|target| One { id: OWN.into(), vmid: i as u32, name: s.name.clone(), place: String::new(), target }));
        }
        out
    }

    /// Puts what is known of the servers into the list of machines and the page that is open.
    pub fn show_servers(&self) {
        let Some(w) = &self.main else { return };
        self.show_old();
        self.show_moves();
        self.show_apps();
        let m = w.global::<Machines>();
        let own = self.settings.servers.iter().enumerate().map(|(i, s)| (s.address.clone(), view::own_row(i, &s.name, &s.address, self.known(OWN, i as u32, true, true)))).collect();
        view::machines(&m, &self.hosts, |h, one| self.known(&h.id, one.vmid, one.can_ssh() && !one.is_nas(), one.is_ubuntu()), own, &mut self.orders.borrow_mut().machines);
        self.show_picked_machines(&m);
        let g = w.global::<Servers>();
        let servers = self.servers();
        let reports: Vec<&Report> = servers.iter().filter_map(|s| self.care.get(&s.target)?.report.as_ref()).collect();
        let busy = |s: &&One| self.care.get(&s.target).is_some_and(Care::is_busy);
        let since = servers.iter().filter_map(|s| self.care.get(&s.target)?.at).min().map(|t| checked(t)).unwrap_or_default();
        let (title, about) = match servers.iter().find(busy) {
            _ if servers.is_empty() => Default::default(),
            Some(s) if !self.updating.is_empty() => ("Updating One after Another".into(), format!("{} now, and {} more after it", s.name, self.updating.len())),
            Some(_) if reports.is_empty() => ("Checking for Updates\u{2026}".into(), "On all Ubuntu servers".to_string()),
            _ if reports.is_empty() => ("Updates Not Checked".into(), "No Ubuntu server let this PC in yet".into()),
            _ => {
                let (title, about) = ubuntu_summary(&reports);
                (title, [about, since].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". "))
            }
        };
        g.set_summary(title.into());
        g.set_about_summary(about.into());
        g.set_can_update_all(self.updating.is_empty() && servers.iter().any(|s| self.care.get(&s.target).is_some_and(|c| !c.is_busy() && c.report.as_ref().is_some_and(|r| r.updates > Some(0)))));
        let opened = w.get_opened();
        let open = servers.iter().find(|s| opened == format!("{}/{}", self.whole(&s.id), s.vmid).as_str());
        // (without the key there is nothing but the card about that)
        let no_way = |s: &One| matches!(self.keys.get(&s.target), Some(KeyState::NotThere | KeyState::SudoAsks)) && self.care.get(&s.target).map_or(true, |c| c.report.is_none());
        let Some(s) = open.filter(|s| !no_way(s)) else { return g.set_known(false) };
        let (new, was) = (self.server_row(s), g.get_now());
        use slint::Model;
        g.set_now(ServerRow {
            had: view::renew(&was.had, new.had.iter().collect(), |a, b| a.target == b.target, |_, r| r).unwrap_or(was.had.clone()),
            shares: view::renew(&was.shares, new.shares.iter().collect(), |a, b| a.target == b.target, |_, r| r).unwrap_or(was.shares.clone()),
            sources: view::renew(&was.sources, new.sources.iter().collect(), |a, b| a.site == b.site && a.id == b.id, |_, r| r).unwrap_or(was.sources.clone()),
            apps: view::renew(&was.apps, new.apps.iter().collect(), |a, b| a.id == b.id && a.container == b.container, |_, r| r).unwrap_or(was.apps.clone()),
            differences: view::renew(&was.differences, new.differences.iter().collect(), |a, b| a.title == b.title, |_, r| r).unwrap_or(was.differences.clone()),
            ..new
        });
        g.set_known(true);
    }

    /// What the list says of a machine: the key and the updates.
    fn known(&self, id: &str, vmid: u32, ssh: bool, ubuntu: bool) -> view::Known {
        let picked = self.picked.as_ref().is_some_and(|p| p.contains(&(self.whole(id), vmid)));
        let Some(target) = self.target(id, vmid).filter(|_| ssh) else { return view::Known { picked, ..Default::default() } };
        let key = self.keys.get(&target).copied();
        if !ubuntu {
            return view::Known { picked, target, key, ..Default::default() };
        }
        let none = Care::default();
        let c = self.care.get(&target).unwrap_or(&none);
        let waiting = self.is_waiting(id, vmid);
        view::Known {
            picked,
            key,
            system: c.report.as_ref().map(|r| r.system.clone()).unwrap_or_default(),
            word: self.word(id, vmid, c),
            problem: c.problem.clone(),
            busy: c.is_busy() || waiting,
            updates: c.report.as_ref().is_some_and(|r| r.updates > Some(0)),
            unread: c.report.is_none() && c.problem.is_empty() && matches!(key, None | Some(KeyState::Works)),
            target,
        }
    }

    fn is_waiting(&self, id: &str, vmid: u32) -> bool {
        self.updating.iter().any(|(i, v)| i == id && *v == vmid)
    }

    /// Its state in a word, once something is known.
    fn word(&self, id: &str, vmid: u32, c: &Care) -> Option<(i32, String)> {
        let of = |n: u32| format!("{n} update{}", if n == 1 { "" } else { "s" });
        Some(match (&c.step(), &c.report) {
            // (the rest of it is on its page)
            (Some(b), _) => (1, if b.chars().count() > 20 { format!("{}\u{2026}", b.split(' ').next().unwrap_or_default()) } else { b.clone() }),
            _ if self.is_waiting(id, vmid) => (1, "Waiting\u{2026}".into()),
            _ if !c.problem.is_empty() => (2, "Problem".into()),
            (_, None) => return None,
            (_, Some(r)) if r.upgrading => (1, "Upgrading".into()),
            (_, Some(r)) => match r.updates {
                None => (2, "Problem".into()),
                Some(0) if r.restart => (1, "Needs a restart".into()),
                Some(0) => (0, "Up to date".into()),
                Some(n) => (1, of(n)),
            },
        })
    }

    // ---- several at once

    /// The picked ones that are still there, as connection and machine, with their names.
    fn picked_machines(&self) -> Vec<(String, u32, String, Option<bool>)> {
        let Some(p) = &self.picked else { return vec![] };
        let there = |id: &str, vmid| p.contains(&(self.whole(id), vmid));
        let mut out: Vec<_> = machines::shown(&self.hosts).flat_map(|h| h.reading.machines.iter().filter(|m| h.usable(m) && there(&h.id, m.vmid)).map(|m| (h.id.clone(), m.vmid, m.name.clone(), Some(m.running)))).collect();
        out.extend(self.settings.servers.iter().enumerate().filter(|(i, _)| there(OWN, *i as u32)).map(|(i, s)| (OWN.to_string(), i as u32, s.name.clone(), None)));
        out
    }

    fn has_updates(&self, id: &str, vmid: u32) -> bool {
        self.target(id, vmid).and_then(|t| self.care.get(&t)).is_some_and(|c| !c.is_busy() && c.report.as_ref().is_some_and(|r| r.updates > Some(0)))
    }

    /// The picked apps that can do this.
    fn picked_apps(&self, can: Option<Power>) -> Vec<(Which, String)> {
        let Some(p) = &self.picked_apps else { return vec![] };
        let of = |(at, container, id): &Which| self.apps_of(at)?.iter().find(|a| (a.kind == Kind::Container) == *container && a.id == *id);
        p.iter().filter_map(|w| of(w).filter(|a| can.is_none_or(|c| a.powers().contains(&c))).map(|a| (w.clone(), a.name().to_string()))).collect()
    }

    /// The apps that the list shows now, or only those below one heading.
    fn apps_in_view(&self, title: Option<&str>) -> Vec<AppRow> {
        use slint::Model;
        let groups = self.main.as_ref().map(|w| w.global::<Apps>().get_groups()).unwrap_or_default();
        groups.iter().filter(|g| title.is_none_or(|t| g.title == t)).flat_map(|g| g.apps.iter().collect::<Vec<_>>()).collect()
    }

    fn show_picked_apps(&self, g: &Apps) {
        if self.picked_apps.is_none() {
            return g.set_selecting(false);
        }
        let all = self.picked_apps(None);
        g.set_selected(if all.is_empty() {
            "Pick the apps that you want to do something with.".into()
        } else {
            let shown: BTreeSet<Which> = self.apps_in_view(None).into_iter().map(which).collect();
            arrange::selected(all.len(), all.iter().filter(|a| shown.contains(&a.0)).count())
        }.into());
        let mut bulk = vec![];
        for power in [Power::Start, Power::Restart, Power::Stop] {
            let names = self.picked_apps(Some(power)).into_iter().map(|a| a.1).collect::<Vec<_>>();
            if let Some(q) = ask(power.word(), &names.iter().map(String::as_str).collect::<Vec<_>>(), "apps") {
                bulk.push(BulkRow { text: power.word().into(), question: if power == Power::Start { String::new() } else { q }.into() });
            }
        }
        if let Some(all) = view::bulk(&g.get_bulk(), bulk) {
            g.set_bulk(all);
        }
        g.set_selecting(true);
    }

    fn bulk_apps(&mut self, what: &str) {
        let Some(power) = Power::of(what) else { return };
        let all = self.picked_apps(Some(power));
        self.picked_apps = None;
        self.notice("", false);
        self.app_failed.clear();
        for (which, _) in all {
            self.app_queue.retain(|(w, _)| *w != which);
            self.app_queue.push((which, power));
        }
        self.next_apps();
        self.show_servers();
    }

    /// Starts what waits on each server that has nothing else to do.
    fn next_apps(&mut self) {
        let servers = if self.app_queue.is_empty() { vec![] } else { self.servers() };
        // (a server that is off or gone by now does none of it)
        self.app_queue.retain(|(w, _)| servers.iter().any(|s| s.target == w.0));
        for s in servers {
            if self.is_waiting(&s.id, s.vmid) || self.care.get(&s.target).is_some_and(|c| !c.lets_apps()) {
                continue;
            }
            if let Some(i) = self.app_queue.iter().position(|(w, _)| w.0 == s.target) {
                let ((_, container, id), power) = self.app_queue.remove(i);
                self.start_job(&s.id, s.vmid, Job::App(if container { Kind::Container } else { Kind::Service }, id, power));
            }
        }
    }

    /// How many are picked, and what can be done with them.
    fn show_picked_machines(&self, g: &Machines) {
        if self.picked.is_none() {
            return g.set_selecting(false);
        }
        let all = self.picked_machines();
        g.set_selected(if all.is_empty() {
            "Pick the machines that you want to do something with.".into()
        } else {
            let shown = view::machines_in_view(g);
            let seen = all.iter().filter(|m| { let whole = self.whole(&m.0); shown.iter().any(|r| r.whole == whole.as_str() && r.vmid == m.1 as i32) }).count();
            arrange::selected(all.len(), seen)
        }.into());
        let names = |f: &dyn Fn(Option<bool>) -> bool| all.iter().filter(|m| f(m.3)).map(|m| m.2.as_str()).collect::<Vec<_>>();
        let mut bulk = vec![];
        if all.iter().any(|m| self.has_updates(&m.0, m.1) && m.3 != Some(false)) {
            bulk.push(BulkRow { text: "Update".into(), ..Default::default() });
        }
        if all.iter().any(|m| m.3 == Some(false)) {
            bulk.push(BulkRow { text: "Start".into(), ..Default::default() });
        }
        if let Some(q) = ask("Restart", &names(&|on| on != Some(false)), "machines") {
            bulk.push(BulkRow { text: "Restart".into(), question: q.into() });
        }
        if let Some(q) = ask("Shut down", &names(&|on| on == Some(true)), "machines") {
            bulk.push(BulkRow { text: "Shut Down".into(), question: q.into() });
        }
        if let Some(all) = view::bulk(&g.get_bulk(), bulk) {
            g.set_bulk(all);
        }
        g.set_selecting(true);
    }

    fn bulk_machines(&mut self, what: &str) {
        let all = self.picked_machines();
        self.picked = None;
        match what {
            "Update" => {
                let these = all.into_iter().filter(|m| self.has_updates(&m.0, m.1) && m.3 != Some(false)).map(|m| (m.0, m.1)).collect();
                self.update_these(these);
            }
            _ => {
                for (id, vmid, _, on) in all {
                    match (what, on) {
                        ("Start", Some(false)) => self.act(id, vmid, 0),
                        ("Restart", Some(true)) => self.act(id, vmid, 2),
                        ("Restart", None) => self.start_job(&id, vmid, Job::Restart),
                        ("Shut Down", Some(true)) => self.act(id, vmid, 1),
                        _ => {}
                    }
                }
            }
        }
        self.show_state();
    }

    fn server_row(&self, s: &One) -> ServerRow {
        let none = Care::default();
        let c = self.care.get(&s.target).unwrap_or(&none);
        let waiting = self.is_waiting(&s.id, s.vmid);
        let report = c.report.as_ref();
        let updates = report.and_then(|r| r.updates);
        let (state, text) = self.word(&s.id, s.vmid, c).unwrap_or((3, "Not checked".into()));
        let (title, about) = match report {
            Some(r) => r.about(),
            None if c.busy.is_some() => ("Checking for Updates\u{2026}".into(), String::new()),
            None => ("Updates Not Checked".into(), "Press Check Now".into()),
        };
        let about = match (&c.doing, &c.step(), report) {
            (Some(p), ..) => p.step.clone(),
            (_, Some(b), Some(_)) => b.clone(),
            _ if waiting => "Waiting for the updates of another server".into(),
            (.., Some(r)) if !r.note.is_empty() => r.note.trim_end_matches('.').to_string(),
            _ => about,
        };
        let share = |m: &crawlspace::core::ubuntu::Mount| {
            let (state, text) = match m.state {
                MountState::Mounted => (0, "Mounted"),
                MountState::NotMounted => (2, "Not mounted"),
                MountState::NoAnswer => (2, "No answer"),
            };
            let how = format!("{}{}{}", if m.kind == "cifs" { ", by SMB" } else { ", by NFS" }, if m.read_only { ", read only" } else { "" }, if m.ours { "" } else { ". Not added by Crawlspace" });
            ShareRow {
                source: format!("{}{how}", m.source.replace(r"\040", " ")).into(),
                target: m.target.as_str().into(),
                state,
                state_text: text.into(),
                question: format!("Take {} off this server? It mounts {}{}. The files stay on the NAS.", m.target.replace(r"\040", " "), m.source.replace(r"\040", " "), if m.ours { "" } else { ", by a line that Crawlspace did not add" }).into(),
                can_mount: m.state == MountState::NotMounted,
            }
        };
        let list = |r: &Report| r.differences(&self.settings.setup).iter().map(|d| DifferenceRow { title: d.title().into(), change: d.change(&self.settings.setup).into() }).collect::<Vec<_>>();
        let source = |f: &crawlspace::core::work::Source| {
            let dead = report.is_some_and(|r| r.dead.iter().any(|d| *d == f.site));
            let (state, text, about) = match (f.on, f.by_upgrade) {
                (true, _) if dead => (2, "No answer", "It gave nothing at the last check. If you no longer need it, take it out of /etc/apt"),
                (true, _) => (0, "On", "Its updates come with the others"),
                (false, true) => (1, "Off", "The upgrade turned it off, and it could not be turned on for this release yet. Each check tries again"),
                (false, false) => (3, "Off", "Somebody turned it off, not the upgrade"),
            };
            SourceRow { id: f.id.as_str().into(), site: f.site.as_str().into(), about: format!("{}. {about}", f.suites).into(), state, state_text: text.into(), on: f.on }
        };
        let apps = report.and_then(|r| r.apps.as_ref());
        let last = report.and_then(|r| r.last.as_ref()).filter(|w| w.end > 0);
        let (about_apps, apps_state, apps_text) = apps.map(|a| crawlspace::core::apps::summary(a)).unwrap_or_default();
        let (about_shares, shares_state, shares_text) = match report {
            Some(r) => crawlspace::core::ubuntu::shares_summary(&r.mounts),
            None => ("As it was before it stopped answering".into(), 3, String::new()),
        };
        let weekly = &self.settings.weekly;
        let weekly = match (weekly.on, weekly.takes(&s.target)) {
            (false, _) => "Off for all Ubuntu servers".into(),
            (_, false) => "Not for this server".into(),
            _ => format!("This server takes part. {}", weekly.when()),
        };
        ServerRow {
            about_apps: about_apps.into(),
            apps_state,
            apps_text: apps_text.into(),
            about_shares: about_shares.into(),
            shares_state,
            shares_text: shares_text.into(),
            weekly: weekly.into(),
            doing: c.doing.as_ref().map(|p| p.step.as_str()).unwrap_or_default().into(),
            log: c.doing.as_ref().map(|p| p.lines.as_str()).unwrap_or_default().into(),
            last: last.map(Work::title).unwrap_or_default().into(),
            last_about: last.map(|w| w.about(&when(w.end))).unwrap_or_default().into(),
            last_kept: last.map(|w| w.kept.join("\n")).unwrap_or_default().into(),
            last_log: last.map(|w| w.log.as_str()).unwrap_or_default().into(),
            last_packages: last.map(Work::packages).unwrap_or_default().into(),
            sources: ModelRc::new(VecModel::from(report.map(|r| r.from.iter().map(source).collect::<Vec<_>>()).unwrap_or_default())),
            apps_known: apps.is_some(),
            apps: ModelRc::new(VecModel::from(apps.map(|a| a.iter().map(|a| self.app_row(s, a, false)).collect::<Vec<_>>()).unwrap_or_default())),
            whole: self.whole(&s.id).into(),
            host: s.id.as_str().into(),
            vmid: s.vmid as i32,
            name: s.name.as_str().into(),
            system: report.map(|r| r.system.clone()).unwrap_or("Ubuntu".into()).into(),
            checked_at: c.at.map(|t| checked(t)).unwrap_or_default().into(),
            updates: title.into(),
            about_updates: about.into(),
            about_setup: report.map(|r| r.about_setup(&self.settings.setup)).unwrap_or_default().into(),
            about_sources: report.map(Report::about_sources).unwrap_or_default().into(),
            state,
            state_text: text.into(),
            problem: c.problem.as_str().into(),
            stuck: self.is_stuck(&s.id, c),
            had: ModelRc::new(VecModel::from(self.had(&s.target))),
            busy: c.is_busy() || waiting,
            checked: report.is_some(),
            action: if updates > Some(0) { "Update Now" } else if report.is_some_and(|r| r.restart) { "Restart" } else { "" }.into(),
            next: report.map(|r| r.next.as_str()).unwrap_or_default().into(),
            about_next: report.map(|r| r.about_next((s.id != OWN).then_some(!self.settings.no_snapshots))).unwrap_or_default().into(),
            shares: ModelRc::new(VecModel::from(report.map(|r| r.mounts.iter().map(share).collect::<Vec<_>>()).unwrap_or_default())),
            differences: ModelRc::new(VecModel::from(report.map(list).unwrap_or_default())),
            fstab: report.map(|r| r.fstab.as_str()).unwrap_or_default().into(),
        }
    }

    /// Checks the servers of which nothing is known yet, or all.
    pub fn check_servers(&mut self, all: bool) {
        for s in self.servers() {
            let new = self.care.get(&s.target).map_or(true, |c| c.report.is_none() && c.problem.is_empty());
            if all || new {
                self.start_job(&s.id, s.vmid, Job::Check);
            }
        }
        self.show_servers();
    }

    pub fn start_job(&mut self, id: &str, vmid: u32, job: Job) {
        let Some(target) = self.target(id, vmid) else { return };
        let care = self.care.entry(target.clone()).or_default();
        if if job.is_app() { !care.lets_apps() } else { care.is_busy() } {
            return;
        }
        if job.is_app() {
            care.turn += 1;
            care.app = Some((job.clone(), job.busy()));
        } else {
            (care.busy, care.checking, care.began) = (Some(job.busy()), job == Job::Check, care.turn);
        }
        care.problem.clear();
        if self.demo {
            let mut r = care.report.clone().unwrap_or_else(|| ubuntu::demo(&target, &self.settings.setup));
            if !job.is_app() {
                care.doing = ubuntu::made_up_progress(&job);
            }
            slint::Timer::single_shot(Duration::from_millis(if !job.is_app() && care.doing.is_some() { 6000 } else { 1200 }), {
                let setup = self.settings.setup.clone();
                move || {
                    ubuntu::made_up(&mut r, &job, &setup);
                    push(Cmd::Care(target, News::Done(job, Ok(()), Some(Box::new(r)))));
                }
            });
            return self.show_servers();
        }
        let around = self.around(id, vmid, &target, &job);
        self.rt.spawn(async move {
            let app = job.is_app();
            let say = |s: Told| match s {
                Told::Step(s) if app => push(Cmd::Care(target.clone(), News::AppStep(s))),
                s => push(Cmd::Care(target.clone(), News::Busy(s))),
            };
            let (done, report) = ubuntu::run(job.clone(), &around, say).await;
            push(Cmd::Care(target, News::Done(job, done, report.map(Box::new))));
        });
        self.show_servers();
    }

    /// Looks at the apps of a server. Its buttons stay as they are meanwhile.
    fn look_at_apps(&mut self, id: &str, vmid: u32) {
        let Some(target) = self.target(id, vmid).filter(|_| !self.demo) else { return };
        if matches!(self.keys.get(&target), Some(KeyState::NotThere | KeyState::SudoAsks)) {
            return;
        }
        let c = self.care.entry(target.clone()).or_default();
        if !c.lets_apps() || c.looking.is_some() {
            return;
        }
        c.looking = Some(c.turn);
        let around = self.around(id, vmid, &target, &Job::Check);
        self.rt.spawn(async move {
            let apps = ubuntu::apps(&around).await;
            push(Cmd::Care(target, News::Apps(apps)));
        });
    }

    // ---- the apps of all servers on one page

    /// Looks at all of them while their page is in view.
    pub fn look_at_all_apps(&mut self) {
        let seen = self.main.as_ref().is_some_and(|w| w.get_page() == 11 && w.window().is_visible() && !w.window().is_minimized());
        if seen {
            for s in self.servers() {
                self.look_at_apps(&s.id, s.vmid);
            }
        }
    }

    /// An app as a row, on the page of its server or of all.
    fn app_row(&self, s: &One, a: &crawlspace::core::apps::App, all: bool) -> AppRow {
        let c = self.care.get(&s.target);
        let word = |i| a.powers().get(i).map(|p: &Power| p.word()).unwrap_or_default().into();
        let now = c.and_then(|c| c.app.as_ref()).and_then(|(job, _)| match job {
            Job::App(kind, id, power) if *kind == a.kind && *id == a.id => Some(power.now()),
            Job::AppUpdate(id) if a.kind == Kind::Container && *id == a.id => Some("Updating\u{2026}"),
            _ => None,
        });
        let which = (s.target.clone(), a.kind == Kind::Container, a.id.clone());
        let now = now.or(self.app_queue.iter().any(|(w, _)| *w == which).then_some("Waiting\u{2026}"));
        let (state, text) = match a.state {
            _ if now.is_some() => (1, now.unwrap_or_default()),
            _ if c.is_some_and(|c| c.silent) => (3, "No answer"),
            State::On if !a.sick => (0, a.state_text()),
            State::Failed | State::Lost => (2, a.state_text()),
            State::Off => (3, a.state_text()),
            _ => (1, a.state_text()),
        };
        AppRow {
            id: a.id.as_str().into(),
            container: a.kind == Kind::Container,
            name: a.name().into(),
            about: if all { [format!("On {}", s.name), a.note()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ") } else { a.details() }.into(),
            state,
            state_text: text.into(),
            web: self.has_web(&s.target, a),
            first: word(0),
            second: word(1),
            picked: self.picked_apps.as_ref().is_some_and(|p| p.contains(&which)),
            ready: !self.is_waiting(&s.id, s.vmid) && c.is_none_or(Care::lets_apps),
            at: s.target.as_str().into(),
            on: s.name.as_str().into(),
            host: s.id.as_str().into(),
            vmid: s.vmid as i32,
        }
    }

    /// Fills in the page with the apps of all servers.
    pub fn show_apps(&self) {
        let Some(w) = self.main.as_ref().filter(|w| w.get_page() == 11) else { return };
        let g = w.global::<Apps>();
        let (mut rows, mut away, mut counts) = (vec![], vec![], (0, 0));
        for s in self.servers() {
            let Some(apps) = self.apps_of(&s.target) else {
                away.push(self.away_row(&s));
                continue;
            };
            rows.extend(apps.iter().map(|a| self.app_row(&s, a, true)));
        }
        for r in &rows {
            counts = (counts.0 + (r.state == 0) as usize, counts.1 + (r.state == 2) as usize);
        }
        rows.sort_by_cached_key(|r| (r.name.to_lowercase(), r.container, r.on.to_lowercase(), r.at.to_string()));
        g.set_any(!rows.is_empty());
        let (state, text) = match counts {
            _ if rows.is_empty() => (3, String::new()),
            (_, 1) => (2, "1 problem".into()),
            (on, 0) => (if on > 0 { 0 } else { 3 }, format!("{on} of {} running", rows.len())),
            (_, n) => (2, format!("{n} problems")),
        };
        g.set_state(state);
        g.set_state_text(text.into());
        view::apps(&g, rows, &mut self.orders.borrow_mut().apps);
        self.show_picked_apps(&g);
        if let Some(all) = view::renew(&g.get_away(), away, |a, b| a.key == b.key, |_, r| r) {
            g.set_away(all);
        }
    }

    /// A server that did not say yet which apps it has, and why.
    fn away_row(&self, s: &One) -> AwayRow {
        let c = self.care.get(&s.target);
        let (about, bad) = match self.keys.get(&s.target) {
            Some(KeyState::NotThere) => ("The key of this PC is not on it yet. Its page puts it there", false),
            Some(KeyState::SudoAsks) => ("sudo asks for a password there. Its page sets it up", false),
            _ if c.is_some_and(|c| c.is_busy() || c.looking.is_some()) => ("Asking it now", false),
            _ => match c.map(Care::problem).filter(|p| !p.is_empty()) {
                Some(why) => (why, true),
                None => ("It did not answer", false),
            },
        };
        AwayRow { key: format!("{}/{}", self.whole(&s.id), s.vmid).into(), name: s.name.as_str().into(), about: about.trim_end_matches('.').into(), bad }
    }

    pub(super) fn around(&self, id: &str, vmid: u32, target: &str, job: &Job) -> Around {
        let report = self.care.get(target).and_then(|c| c.report.as_ref());
        let nas = match job {
            Job::Replace(_, s, _) | Job::Add(s) => self.nas.list.values().map(|o| &o.client).find(|n| n.host().eq_ignore_ascii_case(&s.server)).cloned(),
            _ => None,
        };
        let node = self.hosts.iter().find(|h| h.id == id).and_then(|h| Some(h.machine(vmid)?.node.clone()));
        let machine = node.and_then(|node| Some(Machine { client: self.runs.get(id)?.client.clone(), node, vmid }));
        Around {
            target: target.into(),
            setup: self.settings.setup.clone(),
            fstab: report.map(|r| r.fstab.clone()).unwrap_or_default(),
            machine,
            snapshot: !self.settings.no_snapshots,
            mounted: report.iter().flat_map(|r| &r.mounts).filter(|m| m.state == MountState::Mounted).map(|m| m.target.clone()).collect(),
            nas,
            ssh: Arc::new(sys::WindowsSsh),
            guard: Default::default(),
        }
    }

    // ---- a new share

    fn open_mount(&mut self, id: &str, vmid: u32) {
        let (Some(target), Some(w)) = (self.target(id, vmid), &self.main) else { return };
        let g = w.global::<Servers>();
        let all: Vec<String> = self.new_shares(&target).iter().map(|(s, _)| format!("{}:{}", s.server, s.path)).collect();
        // (nothing to pick from, so it is typed)
        let typed = all.is_empty();
        g.set_new_shares(view::strings(["Pick a share".to_string()].into_iter().chain(all).chain([OTHER_NAS.to_string()])));
        g.set_new_share(typed as i32);
        g.set_typed(typed);
        g.set_nas(self.settings.nas.as_str().into());
        g.set_path(SharedString::new());
        g.set_name(SharedString::new());
        g.set_read_only(false);
        g.set_share_message(SharedString::new());
        g.set_inside(1);
    }

    /// Fills in what belongs to the share that was picked.
    fn picked_share(&mut self, id: &str, vmid: u32) {
        use slint::Model;
        let (Some(target), Some(w)) = (self.target(id, vmid), &self.main) else { return };
        let g = w.global::<Servers>();
        let picked = g.get_new_shares().row_data(g.get_new_share().max(0) as usize).unwrap_or_default();
        g.set_share_message(SharedString::new());
        g.set_typed(picked == OTHER_NAS);
        let (path, name, ro) = match self.new_shares(&target).into_iter().find(|(s, _)| picked == format!("{}:{}", s.server, s.path)) {
            Some((s, ro)) => {
                let used = |n: &str| self.care.get(&target).and_then(|c| c.report.as_ref()).is_some_and(|r| r.mounts.iter().any(|m| m.target == format!("/mnt/{n}")));
                g.set_nas(s.server.as_str().into());
                (s.path, folder_for(&s.name, used), ro)
            }
            None => Default::default(),
        };
        g.set_path(path.into());
        g.set_name(name.into());
        g.set_read_only(ro);
    }

    /// The form for a share, filled in with one that the server had.
    fn add_again(&mut self, id: &str, vmid: u32, at: &str) {
        let Some(k) = self.target(id, vmid).and_then(|t| self.settings.kept.iter().rev().find(|k| k.server == t && k.target == at).cloned()) else { return };
        self.open_mount(id, vmid);
        let Some(target) = self.target(id, vmid) else { return };
        let all: Vec<NasShare> = self.new_shares(&target).into_iter().map(|s| s.0).collect();
        if let (Some(i), Some(w)) = (crawlspace::core::moves::fits(&k.source, &all), &self.main) {
            w.global::<Servers>().set_new_share(i as i32 + 1);
            self.picked_share(id, vmid);
        }
        let Some(w) = &self.main else { return };
        let g = w.global::<Servers>();
        g.set_name(at.trim_start_matches("/mnt/").replace(r"\040", " ").into());
        g.set_read_only(k.read_only);
    }

    // ---- another share at the same folder

    fn open_change(&mut self, id: &str, vmid: u32, at: &str) {
        let (Some(target), Some(w)) = (self.target(id, vmid), &self.main) else { return };
        let Some(m) = self.care.get(&target).and_then(|c| c.report.as_ref()).and_then(|r| r.mounts.iter().find(|m| m.target == at)) else { return };
        let g = w.global::<Servers>();
        let now = m.source.replace(r"\040", " ");
        let all: Vec<String> = self.nas_shares().iter().map(|s| format!("{}:{}", s.server, s.path)).filter(|s| m.state != MountState::Mounted || !s.eq_ignore_ascii_case(&now)).collect();
        g.set_choices(view::strings(["The same as now".to_string()].into_iter().chain(all)));
        g.set_choice(0);
        g.set_changing(at.into());
        g.set_change_now(format!("{now}{}", if m.ours { "" } else { ". Not added by Crawlspace" }).into());
        g.set_change_question(format!("Take {} off this server?{}", at.replace(r"\040", " "), if m.ours { "" } else { " Crawlspace did not add it." }).into());
        g.set_change_read_only(m.read_only);
        g.set_change_was_read_only(m.read_only);
        g.set_change_force(false);
        g.set_compared(SharedString::new());
        g.set_share_message(SharedString::new());
        g.set_inside(3);
    }

    /// The share that is picked on that page.
    fn new_share(&self) -> Option<(String, Share)> {
        use slint::Model;
        let g = self.main.as_ref()?.global::<Servers>();
        // (the first is the one that it has: then only Read Only is another)
        let picked = match g.get_choice() {
            1.. => g.get_choices().row_data(g.get_choice() as usize)?,
            _ if g.get_change_read_only() != g.get_change_was_read_only() => g.get_change_now().trim_end_matches(". Not added by Crawlspace").into(),
            _ => return None,
        };
        let (server, path) = picked.split_once(':')?;
        Some((g.get_changing().into(), Share { server: server.into(), path: path.into(), name: "x".into(), read_only: g.get_change_read_only() }))
    }

    fn compare(&mut self, id: &str, vmid: u32) {
        let (Some(target), Some(w)) = (self.target(id, vmid), &self.main) else { return };
        let g = w.global::<Servers>();
        g.set_compared_bad(false);
        let Some((at, share)) = self.new_share() else { return g.set_compared(SharedString::new()) };
        let off = self.nas.readings().find(|(a, _)| super::nas::host_of(a).eq_ignore_ascii_case(&share.server)).is_some_and(|(_, r)| r.datasets.iter().any(|d| d.path == share.path && !r.is_nfs(d)));
        if off {
            return g.set_compared("NFS is off for it now. Save turns it on, for this server only. The two can't be compared before that.".into());
        }
        g.set_compared("Comparing the two…".into());
        let key = format!("{target} {at} {}:{}", share.server, share.path);
        if self.demo {
            let found = "Everything at the top of the old share is in the new one, too. What is inside its folders was not compared.".to_string();
            return push(Cmd::Care(target, News::Compared(key, Ok((found, false)))));
        }
        let around = self.around(id, vmid, &target, &Job::Check);
        self.rt.spawn(async move {
            let r = ubuntu::compare(&around, &at, &share).await;
            push(Cmd::Care(target, News::Compared(key, r)));
        });
    }

    pub fn on_care(&mut self, target: String, news: News) {
        if let News::Compared(key, r) = news {
            // (another one may be picked by now)
            if let (Some((at, s)), Some(w)) = (self.new_share(), &self.main) {
                if key == format!("{target} {at} {}:{}", s.server, s.path) {
                    let (text, bad) = r.unwrap_or_else(|why| (why, true));
                    w.global::<Servers>().set_compared(text.into());
                    w.global::<Servers>().set_compared_bad(bad);
                }
            }
            return;
        }
        let c = self.care.entry(target.clone()).or_default();
        match news {
            News::Compared(..) => {}
            News::Apps(now) => {
                let fresh = c.looking.take().is_none_or(|t| t == c.turn) && c.lets_apps();
                // (a job that began meanwhile tells it itself)
                if fresh {
                    c.silent = now.is_none();
                }
                if let Some(now) = now.filter(|_| fresh) {
                    if let Some(r) = &mut c.report {
                        r.apps = Some(now.clone());
                    }
                    self.watch.apps.insert(target.clone(), now);
                    self.warn(&target);
                }
            }
            News::Done(job, done, now) if job.is_app() => {
                c.app = None;
                if let Some(apps) = now.and_then(|n| n.apps) {
                    c.silent = false;
                    self.watch.apps.insert(target.clone(), apps.clone());
                    if let Some(r) = &mut c.report {
                        r.apps = Some(apps);
                    }
                }
                c.problem = done.as_ref().err().cloned().unwrap_or_default();
                self.record_job(&target, &job, &done);
                if let (Err(why), Job::App(kind, id, _), true) = (&done, &job, self.main.as_ref().is_some_and(|w| w.get_page() == 11)) {
                    let on = self.servers().into_iter().find(|s| s.target == target).map_or(target.clone(), |s| s.name);
                    self.app_failed.push(format!("{} on {on}: {why}", crawlspace::core::apps::name(id, *kind)));
                    self.notice(&self.app_failed.join("\n"), true);
                }
                self.warn(&target);
                self.app_done(&target);
                self.server_was_busy(&target);
            }
            News::AppStep(s) => {
                if let Some(a) = &mut c.app {
                    a.1 = s;
                }
            }
            News::Busy(Told::Step(s)) => (c.busy, c.doing) = (Some(s), None),
            News::Busy(Told::Progress(p)) => c.doing = Some(p),
            News::Done(job, done, report) => {
                (c.busy, c.doing, c.checking) = (None, None, false);
                let running = report.as_ref().is_some_and(|r| r.upgrading);
                let news = report.is_some();
                match (report, &mut c.report) {
                    // (only its shares and drives were looked at)
                    (Some(r), Some(known)) if job.is_share() && !self.demo => {
                        (known.mounts, known.fstab, known.drives, known.note) = (r.mounts, r.fstab, r.drives, r.note);
                        known.nfs |= matches!(job, Job::Add(_)) && done.is_ok();
                    }
                    (Some(mut r), _) => {
                        if c.turn != c.began {
                            // (it may have looked before an app was started or stopped)
                            r.apps = self.watch.apps.get(&target).cloned().or(r.apps);
                        }
                        c.silent = false;
                        c.report = Some(*r);
                        c.at = Some(chrono::Local::now());
                    }
                    _ => {}
                }
                let seen = c.report.clone().filter(|_| news);
                c.problem = done.as_ref().err().cloned().unwrap_or_default();
                if let (Job::Replace(..), Some(w)) = (&job, &self.main) {
                    let g = w.global::<Servers>();
                    g.set_share_message(done.as_ref().err().cloned().unwrap_or_default().into());
                    if done.is_ok() && g.get_inside() == 3 {
                        g.set_inside(8);
                    }
                }
                if let (Job::Add(s), Some(w)) = (&job, &self.main) {
                    let g = w.global::<Servers>();
                    g.set_share_message(done.as_ref().err().cloned().unwrap_or_default().into());
                    if done.is_ok() {
                        if g.get_inside() == 1 {
                            g.set_inside(8);
                        }
                        g.set_path(SharedString::new());
                        g.set_name(SharedString::new());
                        self.settings.nas = s.server.clone();
                        let s = s.clone();
                        self.remember_share(&s);
                    }
                }
                self.record_job(&target, &job, &done);
                let weekly = self.sheets.weekly.contains(&target);
                let restarts = weekly && matches!(job, Job::Update | Job::Restart) && self.weekly_done(&target, &job, &done);
                if job == Job::Update && !restarts || job == Job::Restart && weekly {
                    // (in the weekly round one that is off or fails does not hold up the others, only
                    // one that did not come back)
                    self.next_update(done.is_ok() || weekly && job == Job::Update);
                }
                if let Some(r) = seen {
                    self.keep_shares(&target, &r);
                    self.seen(&target, &r);
                    self.same_system(&target, &r.system);
                    self.warn(&target);
                }
                self.server_done(&target, &done);
                if matches!(job, Job::Remove(_)) {
                    self.let_go(&target, &done);
                }
                self.moved(&target, &job, &done);
                if matches!(job, Job::Add(_) | Job::Replace(..)) && !self.demo {
                    // (the TrueNAS let it in, or got NFS turned on)
                    self.read_nas();
                }
                match &job {
                    Job::Update if weekly => {}
                    Job::Update if self.updating.is_empty() || done.is_err() => self.tell(&target, &job, &done),
                    Job::Upgrade(_) => self.tell(&target, &job, &done),
                    // (Crawlspace was closed while it ran)
                    Job::Check if running && !self.demo => {
                        if let Some(s) = self.servers().into_iter().find(|s| s.target == target) {
                            self.start_job(&s.id, s.vmid, Job::Upgrade(String::new()));
                        }
                    }
                    _ => {}
                }
            }
        }
        self.next_apps();
        self.renew_old();
        self.show_servers();
        self.show_sheets();
    }

    /// Writes down what was done on a server.
    fn record_job(&mut self, target: &str, job: &Job, done: &Result<(), String>) {
        use crawlspace::core::apps::name;
        use crawlspace::core::history::About;
        let on = self.servers().into_iter().find(|s| s.target == target).map_or(target.to_string(), |s| s.name);
        let mut text = String::new();
        let (about, title) = match job {
            Job::Check => return,
            Job::Update => {
                text = self.care.get(target).and_then(|c| c.report.as_ref()?.last.as_ref()).map(|w| w.about("").trim_start_matches(", ").to_string()).unwrap_or_default();
                (About::Updates, format!("Updated {on}"))
            }
            Job::Upgrade(to) => (About::Updates, if to.is_empty() { format!("Upgraded {on}") } else { format!("Upgraded {on} to Ubuntu {to}") }),
            Job::Restart | Job::ForceRestart => (About::Machine, format!("Restarted {on}")),
            Job::Apply(d) => (About::Machine, format!("{} on {on}", d.title())),
            Job::TurnOn(_, site) => (About::Updates, format!("Turned On {site} on {on}")),
            Job::Add(s) => (About::Share, format!("Mounted {} on {on}", s.target())),
            Job::Mount(t) | Job::PutBack(t, _) => (About::Share, format!("Mounted {t} on {on}")),
            Job::Remove(t) | Job::ForceRemove(t) => (About::Share, format!("Took {t} off {on}")),
            Job::Replace(t, ..) => (About::Share, format!("Changed {t} on {on}")),
            Job::App(kind, id, p) => (About::App, format!("{} {} on {on}", match p { Power::Start => "Started", Power::Stop => "Stopped", Power::Restart => "Restarted", Power::Install => "Installed" }, name(id, *kind))),
            Job::AppBoot(kind, id, yes) => (About::App, format!("{} Starts with {on}{}", name(id, *kind), if *yes { "" } else { " No Longer" })),
            Job::AppUpdate(id) => (About::App, format!("Updated {id} on {on}")),
            Job::GrowDisk(_) => (About::Disk, format!("{on} Uses the Larger Disk")),
        };
        if let Err(why) = done {
            text = why.clone();
        }
        self.record(about, title, text, done.is_err());
    }

    /// The shares and drives as they were seen in the background.
    pub fn care_seen(&mut self, target: &str, r: &Report) {
        self.keep_shares(target, r);
        if self.nas.is_open() || self.nas.is_busy() {
            return;
        }
        if let Some(c) = self.care.get_mut(target).filter(|c| !c.is_busy()) {
            if let Some(known) = &mut c.report {
                (known.mounts, known.fstab, known.drives) = (r.mounts.clone(), r.fstab.clone(), r.drives.clone());
            }
        }
        self.show_servers();
    }

    /// The list of machines says what Proxmox heard from the guest agent, which may be older.
    fn same_system(&self, target: &str, system: &str) {
        let Some(s) = self.servers().into_iter().find(|s| s.target == target) else { return };
        let known = self.hosts.iter().find(|h| h.id == s.id).and_then(|h| h.machine(s.vmid)?.guest.system.clone());
        if let Some(run) = self.runs.get(&s.id).filter(|_| known.is_some_and(|k| k != system)) {
            run.client.ask_again(s.vmid);
            run.wake.notify_one();
        }
    }

    /// A message of Windows when something ends that takes long.
    fn tell(&self, target: &str, job: &Job, done: &Result<(), String>) {
        let Some(name) = self.servers().into_iter().find(|s| s.target == target).map(|s| s.name).filter(|_| !self.demo) else { return };
        let what = if *job == Job::Update { "Update" } else { "Upgrade" };
        match (done, self.care.get(target).and_then(|c| c.report.as_ref())) {
            (Err(why), _) => tray::notify(&format!("The {what} of {name} Needs a Look"), why),
            (Ok(()), Some(r)) => {
                let mut text = r.last.as_ref().map(|w| w.about(&r.system)).unwrap_or(r.system.clone());
                let off: Vec<&str> = r.from.iter().filter(|s| s.by_upgrade).map(|s| s.site.as_str()).collect();
                if *job != Job::Update && !off.is_empty() {
                    text += &format!(". Still off: {}", off.join(", "));
                }
                tray::notify(&format!("The {what} of {name} Is Done"), &format!("{text}."));
            }
            _ => {}
        }
    }

    /// Updates all servers, one after another.
    fn update_all(&mut self) {
        let all = self.servers().into_iter().filter(|s| self.has_updates(&s.id, s.vmid)).map(|s| (s.id, s.vmid)).collect();
        self.update_these(all);
    }

    pub fn update_these(&mut self, all: Vec<(String, u32)>) {
        let on_its_way = !self.updating.is_empty();
        for one in all {
            if !self.updating.contains(&one) {
                self.updating.push(one);
            }
        }
        if !on_its_way && !self.updating.is_empty() {
            let (id, vmid) = self.updating.remove(0);
            self.start_job(&id, vmid, Job::Update);
        }
        self.show_servers();
    }

    fn next_update(&mut self, worked: bool) {
        if self.updating.is_empty() {
            return;
        }
        if worked {
            let (id, vmid) = self.updating.remove(0);
            return self.start_job(&id, vmid, Job::Update);
        }
        for (id, vmid) in std::mem::take(&mut self.updating) {
            if let Some(c) = self.target(&id, vmid).and_then(|t| self.care.get_mut(&t)) {
                c.problem = "Not updated, because the update of another server failed first.".into();
            }
        }
    }

    /// Asks everything again: DNS and UniFi, the keys, and the updates.
    fn check_all(&mut self) {
        self.on_entry_click(entry::Click::Refresh);
        self.check_keys(true);
        self.check_servers(true);
    }

    /// Every machine that can be picked: of those that the list shows now.
    fn all_pickable(&self) -> BTreeSet<(String, u32)> {
        let shown = self.main.as_ref().map(|w| view::machines_in_view(&w.global::<Machines>())).unwrap_or_default();
        keys(shown.into_iter())
    }

    pub fn on_pick(&mut self, p: Pick) {
        match p {
            Pick::Check => {
                self.orders.get_mut().machines.again();
                return self.check_all();
            }
            Pick::Bulk(what) => return self.bulk_machines(&what),
            Pick::Select(on) => self.picked = on.then(BTreeSet::new),
            Pick::All => self.picked = Some(self.all_pickable()),
            Pick::Part(..) | Pick::Group(..) => {
                let Some(w) = &self.main else { return };
                let m = w.global::<Machines>();
                use slint::Model;
                let (rows, on) = match &p {
                    Pick::Group(title, on) => (m.get_groups().iter().find(|g| g.title == title.as_str()).map(|g| g.machines), *on),
                    Pick::Part(whole, _, on) if whole == OWN => (Some(m.get_own_listed()), *on),
                    Pick::Part(whole, name, on) => (m.get_hosts().iter().find(|h| h.whole == whole.as_str() && h.name == name.as_str()).map(|h| h.listed), *on),
                    _ => return,
                };
                let below = keys(rows.iter().flat_map(Model::iter));
                if let Some(p) = &mut self.picked {
                    if on { p.extend(below) } else { p.retain(|one| !below.contains(one)) };
                }
            }
            Pick::One(key, on) => {
                let one = key.rsplit_once('/').and_then(|(whole, n)| Some((whole.to_string(), n.parse().ok()?)));
                if let (Some(p), Some(one)) = (&mut self.picked, one) {
                    if on { p.insert(one) } else { p.remove(&one) };
                }
            }
        }
        self.show_servers();
    }

    pub fn on_server_click(&mut self, c: ServerClick) {
        match c {
            ServerClick::Check(id, vmid) => self.start_job(&id, vmid, Job::Check),
            ServerClick::UpdateAll => self.update_all(),
            ServerClick::Act(id, vmid) => {
                let updates = self.target(&id, vmid).and_then(|t| self.care.get(&t)?.report.as_ref()?.updates);
                self.start_job(&id, vmid, if updates > Some(0) { Job::Update } else { Job::Restart });
            }
            ServerClick::Upgrade(id, vmid) => {
                let next = self.target(&id, vmid).and_then(|t| self.care.get(&t)?.report.as_ref().map(|r| r.next.clone())).unwrap_or_default();
                if !next.is_empty() {
                    self.start_job(&id, vmid, Job::Upgrade(next));
                }
            }
            ServerClick::Share(id, vmid, target, action) => {
                let job = match action.as_str() {
                    "Mount" => Job::Mount(target),
                    "Remove" => Job::Remove(target),
                    "Force" => Job::ForceRemove(target),
                    "Restart" => Job::ForceRestart,
                    _ => return,
                };
                self.start_job(&id, vmid, job);
            }
            ServerClick::App(id, vmid, container, app, action) => {
                if let Some(power) = Power::of(&action).filter(|_| !self.is_waiting(&id, vmid)) {
                    if self.main.as_ref().is_some_and(|w| w.get_page() == 11) {
                        self.notice("", false);
                        self.app_failed.clear();
                    }
                    self.start_job(&id, vmid, Job::App(if container { Kind::Container } else { Kind::Service }, app, power));
                }
            }
            ServerClick::LookAtApps(id, vmid) => {
                // (the first check says it, too)
                if self.target(&id, vmid).is_some_and(|t| self.apps_of(&t).is_some()) {
                    self.look_at_apps(&id, vmid);
                }
            }
            ServerClick::LookAtAllApps => self.look_at_all_apps(),
            ServerClick::SearchedApps => self.show_apps(),
            ServerClick::SelectApps(on) => {
                self.picked_apps = on.then(BTreeSet::new);
                self.show_apps();
            }
            ServerClick::SelectAllApps => {
                // (those that the list shows now)
                self.picked_apps = Some(self.apps_in_view(None).into_iter().filter(view::can_pick_app).map(which).collect());
                self.show_apps();
            }
            ServerClick::PickApps(title, on) => {
                let these: BTreeSet<Which> = self.apps_in_view(Some(&title)).into_iter().filter(view::can_pick_app).map(which).collect();
                if let Some(p) = &mut self.picked_apps {
                    if on { p.extend(these) } else { p.retain(|one| !these.contains(one)) };
                }
                self.show_apps();
            }
            ServerClick::PickApp(which, on) => {
                if let Some(p) = &mut self.picked_apps {
                    if on { p.insert(which) } else { p.remove(&which) };
                }
                self.show_apps();
            }
            ServerClick::BulkApps(what) => self.bulk_apps(&what),
            ServerClick::OpenChange(id, vmid, at) => self.open_change(&id, vmid, &at),
            ServerClick::OpenMount(id, vmid) => self.open_mount(&id, vmid),
            ServerClick::PickedShare(id, vmid) => self.picked_share(&id, vmid),
            ServerClick::Compare(id, vmid) => self.compare(&id, vmid),
            ServerClick::Change(id, vmid) => {
                let (Some((at, share)), Some(w)) = (self.new_share(), &self.main) else { return };
                let why = share.problem().unwrap_or_default();
                w.global::<Servers>().set_share_message(why.into());
                let force = w.global::<Servers>().get_change_force();
                if why.is_empty() {
                    self.start_job(&id, vmid, Job::Replace(at, share, force));
                }
            }
            ServerClick::Apply(id, vmid, i) => {
                let d = self.target(&id, vmid).and_then(|t| self.care.get(&t)?.report.as_ref()?.differences(&self.settings.setup).into_iter().nth(i as usize));
                match (d, self.settings.setup.problem()) {
                    (Some(d), None) => self.start_job(&id, vmid, Job::Apply(d)),
                    (Some(_), Some(why)) => {
                        if let Some(c) = self.target(&id, vmid).and_then(|t| self.care.get_mut(&t)) {
                            c.problem = format!("The Standard Setup has a mistake. {why}");
                        }
                        self.show_servers();
                    }
                    _ => {}
                }
            }
            ServerClick::TurnOn(id, vmid, source) => {
                let site = self.target(&id, vmid).and_then(|t| self.care.get(&t)?.report.as_ref()?.from.iter().find(|f| f.id == source).map(|f| f.site.clone()));
                if let Some(site) = site {
                    self.start_job(&id, vmid, Job::TurnOn(source, site));
                }
            }
            ServerClick::Mount(id, vmid) => {
                let Some(w) = &self.main else { return };
                let g = w.global::<Servers>();
                let text = |s: SharedString| s.trim().to_string();
                let share = Share { server: text(g.get_nas()).to_lowercase(), path: text(g.get_path()), name: text(g.get_name()), read_only: g.get_read_only() };
                g.set_share_message(share.problem().unwrap_or_default().into());
                if share.problem().is_none() {
                    self.start_job(&id, vmid, Job::Add(share));
                }
            }
            ServerClick::AddAgain(id, vmid, at) => self.add_again(&id, vmid, &at),
            ServerClick::ForgetShare(id, vmid, at) => {
                if let Some(t) = self.target(&id, vmid) {
                    self.forget_share(&t, &at);
                }
            }
            ServerClick::OpenOld => self.open_old(),
            ServerClick::ChooseOld(i, choice) => self.choose_old(i, choice),
            ServerClick::MoveOld => self.move_old(),
            ServerClick::Forget(i) => {
                if (i as usize) < self.settings.servers.len() {
                    self.settings.servers.remove(i as usize);
                    self.save();
                }
                self.show_servers();
            }
            ServerClick::Snapshots(on) => {
                self.settings.no_snapshots = !on;
                self.save();
            }
            ServerClick::Added(s) => {
                self.settings.servers.push(s);
                self.save();
                self.check_servers(false);
            }
        }
    }

    /// Keeps a share, so that it can be picked for the next machine.
    pub fn remember_share(&mut self, s: &Share) {
        let one = NasShare { server: s.server.clone(), path: s.path.trim_end_matches('/').into(), name: s.name.clone() };
        if !self.settings.shares.contains(&one) {
            self.settings.shares.push(one);
        }
        self.settings.nas = s.server.clone();
        self.save();
    }

    /// The shares to pick from: the ones used before, and those that the checked servers have.
    pub fn show_shares(&self, w: &New) {
        let mut all = self.nas_shares();
        for s in &self.settings.shares {
            if !all.iter().any(|o| o.server == s.server && o.path == s.path) {
                all.push(s.clone());
            }
        }
        for m in self.care.values().filter_map(|c| c.report.as_ref()).flat_map(|r| &r.mounts).filter(|m| m.kind.starts_with("nfs")) {
            let (Some((server, path)), Some(name)) = (m.source.split_once(':'), m.target.strip_prefix("/mnt/")) else { continue };
            let s = Share { server: server.to_lowercase(), path: path.replace(r"\040", " ").trim_end_matches('/').into(), name: name.trim_end_matches('/').into(), read_only: true };
            let known = all.iter().any(|o| o.server == s.server && o.path == s.path);
            if s.problem().is_none() && !known {
                all.push(NasShare { server: s.server, path: s.path, name: s.name });
            }
        }
        all.sort_by_key(|s| s.name.to_lowercase());
        let rows: Vec<ShareChoice> = all.iter().map(|s| ShareChoice { name: s.name.as_str().into(), source: format!("{}:{}", s.server, s.path).into(), how: 0 }).collect();
        w.set_shares(ModelRc::new(VecModel::from(rows)));
        w.set_nas(self.settings.nas.as_str().into());
    }

    /// Fills in the page of the machines when it opens.
    pub fn open_servers(&mut self) {
        if let Some(w) = &self.main {
            let g = w.global::<Servers>();
            g.set_snapshot(!self.settings.no_snapshots);
            if g.get_nas().is_empty() {
                g.set_nas(self.settings.nas.as_str().into());
            }
        }
        self.show_keys();
        self.check_keys(false);
        self.check_servers(false);
    }
}

/// The rows that can be picked, as they are kept in `picked`.
fn keys(rows: impl Iterator<Item = crate::MachineRow>) -> BTreeSet<(String, u32)> {
    rows.filter(|r| r.usable).map(|r| (r.whole.to_string(), r.vmid as u32)).collect()
}

/// What the user does with the list of machines.
#[derive(Debug)]
pub enum Pick {
    Check,
    Select(bool),
    All,
    One(String, bool),
    /// All below one heading.
    Part(String, String, bool),
    /// The same when the headings are not hosts.
    Group(String, bool),
    Bulk(String),
}

pub fn wire_machines(m: &Machines) {
    let send = |p| click(Click::Pick(p));
    m.on_check(move || send(Pick::Check));
    m.on_select(move |on| send(Pick::Select(on)));
    m.on_select_all(move || send(Pick::All));
    m.on_pick(move |key, on| send(Pick::One(key.into(), on)));
    m.on_pick_all(move |whole, name, on| send(Pick::Part(whole.into(), name.into(), on)));
    m.on_pick_group(move |title, on| send(Pick::Group(title.into(), on)));
    m.on_start_bulk(move |what| send(Pick::Bulk(what.into())));
    m.on_put_key(|id, vmid| click(Click::PutKey(id.into(), vmid as u32)));
}

/// Asked with their names, as long as those can be read at a glance.
fn ask(what: &str, which: &[&str], things: &str) -> Option<String> {
    Some(match which {
        [] => return None,
        [one] => format!("{what} {one}?"),
        [first @ .., last] if which.len() < 5 => format!("{what} {} and {last}?", first.join(", ")),
        _ => format!("{what} {} {things}?", which.len()),
    })
}

fn checked(t: chrono::DateTime<chrono::Local>) -> String {
    format!("Checked {}", when(t.timestamp()).trim_start_matches("Today "))
}

/// A time of a server in words, on this PC's clock.
fn when(at: i64) -> String {
    let Some(t) = chrono::DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&chrono::Local)) else { return String::new() };
    if t.date_naive() == chrono::Local::now().date_naive() { t.format("Today %H:%M").to_string() } else { t.format("%-d %B %H:%M").to_string() }
}

/// The shares that the user picked for a new machine.
pub fn picked(w: &New) -> Vec<Share> {
    use slint::Model;
    let one = |c: ShareChoice| {
        let (server, path) = c.source.split_once(':')?;
        Some(Share { server: server.into(), path: path.into(), name: c.name.as_str().into(), read_only: c.how != 2 })
    };
    w.get_shares().iter().filter(|c| c.how > 0).filter_map(one).collect()
}

pub fn wire_new(main: &MainWindow) {
    let w = main.global::<New>();
    use slint::Model;
    let weak = main.as_weak();
    w.on_share_how(move |i, how| {
        let Some(rows) = weak.upgrade().map(|w| w.global::<New>().get_shares()) else { return };
        if let Some(c) = rows.row_data(i as usize) {
            rows.set_row_data(i as usize, ShareChoice { how, ..c });
        }
    });
    let weak = main.as_weak();
    w.on_add_share(move |nas, path, name| {
        let Some(w) = weak.upgrade() else { return SharedString::new() };
        let w = w.global::<New>();
        let s = Share { server: nas.trim().to_lowercase(), path: path.trim().trim_end_matches('/').into(), name: name.trim().into(), read_only: true };
        if let Some(p) = s.problem() {
            return p.into();
        }
        let mut rows: Vec<ShareChoice> = w.get_shares().iter().collect();
        let source = SharedString::from(format!("{}:{}", s.server, s.path));
        rows.retain(|r| r.source != source);
        if rows.iter().any(|r| r.name == s.name.as_str()) {
            return format!("There is a share called {} already. Pick another name.", s.name).into();
        }
        rows.push(ShareChoice { name: s.name.into(), source, how: 1 });
        w.set_shares(ModelRc::new(VecModel::from(rows)));
        SharedString::new()
    });
}

/// An app: user@host, whether it is a container, and its id.
pub type Which = (String, bool, String);

fn which(r: AppRow) -> Which {
    (r.at.into(), r.container, r.id.into())
}

pub enum ServerClick {
    Check(String, u32),
    UpdateAll,
    Act(String, u32),
    Upgrade(String, u32),
    OpenChange(String, u32, String),
    OpenMount(String, u32),
    PickedShare(String, u32),
    Compare(String, u32),
    Change(String, u32),
    Share(String, u32, String, String),
    Apply(String, u32, i32),
    TurnOn(String, u32, String),
    App(String, u32, bool, String, String),
    LookAtApps(String, u32),
    LookAtAllApps,
    SearchedApps,
    SelectApps(bool),
    SelectAllApps,
    PickApp(Which, bool),
    /// All below one heading.
    PickApps(String, bool),
    BulkApps(String),
    Mount(String, u32),
    AddAgain(String, u32, String),
    ForgetShare(String, u32, String),
    OpenOld,
    /// Which one, and what it gets.
    ChooseOld(usize, usize),
    MoveOld,
    Forget(i32),
    Snapshots(bool),
    Added(Server),
}

/// Slint compares the lists inside a row by where they are, not by what is in them.
pub fn wire(w: &MainWindow) {
    let g = w.global::<Servers>();
    let send = |c| click(Click::Server(c));
    g.on_check(move |id, vmid| send(ServerClick::Check(id.into(), vmid as u32)));
    let apps = w.global::<Apps>();
    apps.on_act(move |id, vmid, container, app, action| send(ServerClick::App(id.into(), vmid as u32, container, app.into(), action.into())));
    apps.on_look_all(move || send(ServerClick::LookAtAllApps));
    apps.on_select(move |on| send(ServerClick::SelectApps(on)));
    apps.on_select_all(move || send(ServerClick::SelectAllApps));
    apps.on_pick(move |at, container, id, on| send(ServerClick::PickApp((at.into(), container, id.into()), on)));
    apps.on_pick_group(move |title, on| send(ServerClick::PickApps(title.into(), on)));
    apps.on_start_bulk(move |what| send(ServerClick::BulkApps(what.into())));
    apps.on_searched(move || send(ServerClick::SearchedApps));
    apps.on_machine(|key| click(Click::ShowMachine(key.into())));
    apps.on_look(move |id, vmid| send(ServerClick::LookAtApps(id.into(), vmid as u32)));
    g.on_update_all(move || send(ServerClick::UpdateAll));
    g.on_act(move |id, vmid| send(ServerClick::Act(id.into(), vmid as u32)));
    g.on_upgrade(move |id, vmid| send(ServerClick::Upgrade(id.into(), vmid as u32)));
    g.on_open_change(move |id, vmid, t| send(ServerClick::OpenChange(id.into(), vmid as u32, t.into())));
    g.on_open_mount(move |id, vmid| send(ServerClick::OpenMount(id.into(), vmid as u32)));
    g.on_picked_share(move |id, vmid| send(ServerClick::PickedShare(id.into(), vmid as u32)));
    g.on_compare(move |id, vmid| send(ServerClick::Compare(id.into(), vmid as u32)));
    g.on_change(move |id, vmid| send(ServerClick::Change(id.into(), vmid as u32)));
    g.on_share(move |id, vmid, t, a| send(ServerClick::Share(id.into(), vmid as u32, t.into(), a.into())));
    g.on_apply(move |id, vmid, i| send(ServerClick::Apply(id.into(), vmid as u32, i)));
    g.on_turn_on(move |id, vmid, s| send(ServerClick::TurnOn(id.into(), vmid as u32, s.into())));
    g.on_mount(move |id, vmid| send(ServerClick::Mount(id.into(), vmid as u32)));
    g.on_add_again(move |id, vmid, t| send(ServerClick::AddAgain(id.into(), vmid as u32, t.into())));
    g.on_forget_share(move |id, vmid, t| send(ServerClick::ForgetShare(id.into(), vmid as u32, t.into())));
    g.on_open_old(move || send(ServerClick::OpenOld));
    g.on_choose_old(move |i, c| send(ServerClick::ChooseOld(i.max(0) as usize, c.max(0) as usize)));
    g.on_move_old(move || send(ServerClick::MoveOld));
    g.on_forget(move |i| send(ServerClick::Forget(i)));
    let weak = w.as_weak();
    g.on_snapshot_edited(move || {
        if let Some(w) = weak.upgrade() {
            send(ServerClick::Snapshots(w.global::<Servers>().get_snapshot()));
        }
    });
    let weak = w.as_weak();
    g.on_add(move |name, address| {
        let Some(w) = weak.upgrade() else { return false };
        let address = address.trim().to_lowercase();
        let ok = ssh::valid_host(&address) && !crawlspace::core::settings::is_ip(&address);
        w.global::<Servers>().set_add_message(if ok { "" } else { "Type its name in DNS, such as garage-pi.lan." }.into());
        if ok {
            let name = if name.trim().is_empty() { address.clone() } else { name.trim().to_string() };
            send(ServerClick::Added(Server { name, address }));
        }
        ok
    });
}
