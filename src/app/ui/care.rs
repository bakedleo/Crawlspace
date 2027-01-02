//! The Ubuntu servers among the machines: which there are, what is known of each, and the jobs on
//! them.

use super::*;
use crate::{ServerRow, Servers, ShareChoice};
use crawlspace::core::apps::{Kind, Power};
use crawlspace::core::fleet;
use crawlspace::core::sheet::when;
use crawlspace::core::settings::{NasShare, Server};
use crawlspace::core::ubuntu::{folder_for, MountState, Report, Share};
use std::collections::BTreeSet;
use crawlspace::core::work::Progress;
use crawlspace::net::ubuntu::{self, Around, Job, Machine, Told};

/// The id of the servers that the user added, in place of a Proxmox connection's.
pub const OWN: &str = "own";

/// The last one in the list of shares.
pub(super) const OTHER_NAS: &str = "From Another NAS";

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
    /// The containers that have a newer image, and when that was asked.
    newer: BTreeSet<String>,
    newer_at: Option<Instant>,
}

/// How often the registries are asked for newer images.
const IMAGES_EVERY: Duration = Duration::from_secs(12 * 3600);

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

    /// How far the updates are that run now.
    pub fn doing(&self) -> Option<&Progress> {
        self.doing.as_ref()
    }

    /// When it was checked, in words.
    pub fn checked(&self) -> String {
        self.at.map(|t| when(t.timestamp())).unwrap_or_default()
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
    /// The containers that have a newer image, of those whose registry answered.
    Newer(Vec<(String, bool)>),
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

    /// Puts what is known of the servers into the page that is open.
    pub fn show_servers(&self) {
        let Some(w) = &self.main else { return };
        self.show_moves();
        let g = w.global::<Servers>();
        let opened = w.get_opened();
        let servers = self.servers();
        let open = servers.iter().find(|s| opened == self.place_of(s).as_str());
        // (without the key there is nothing but the line about that)
        let report = open.and_then(|s| Some((s, self.care.get(&s.target)?)));
        g.set_known(report.is_some_and(|(_, c)| c.report.is_some()));
        if let Some((s, c)) = report {
            g.set_now(ServerRow {
                whole: self.whole(&s.id).into(),
                host: s.id.as_str().into(),
                vmid: s.vmid as i32,
                name: s.name.as_str().into(),
                busy: c.is_busy() || self.is_waiting(&s.id, s.vmid),
                work: c.step().unwrap_or_default().into(),
                fstab: c.report.as_ref().map(|r| r.fstab.as_str()).unwrap_or_default().into(),
            });
        }
        self.show_sheets();
    }

    /// "whole/number" of a server.
    pub(super) fn place_of(&self, s: &One) -> String {
        format!("{}/{}", self.whole(&s.id), s.vmid)
    }

    /// What the lists say of a machine, by "whole/number".
    pub(super) fn known(&self, key: &str) -> fleet::Known {
        let Some((id, vmid)) = self.at_key(key) else { return Default::default() };
        let m = self.hosts.iter().find(|h| h.id == id).and_then(|h| h.machine(vmid));
        let target = self.target(&id, vmid);
        let (ssh, ubuntu) = match m {
            Some(m) => (m.can_ssh() && !m.is_nas(), m.is_ubuntu() && !m.is_nas()),
            None => (true, true),
        };
        let mut k = fleet::Known { ssh: ssh && target.is_some(), desktop: m.is_some_and(|m| m.can_desktop()), ..Default::default() };
        let Some(target) = target.filter(|_| ssh) else { return k };
        k.key = self.keys.get(&target).copied();
        k.ubuntu = ubuntu;
        k.disk = self.watch.drives(&target).and_then(|d| d.iter().find(|d| d.name == "/").cloned());
        if let Some(c) = self.care.get(&target).filter(|_| ubuntu) {
            k.busy = c.step();
            k.problem = c.problem.clone();
            if let Some(r) = &c.report {
                (k.system, k.updates, k.restart) = (r.system.clone(), r.updates.unwrap_or(0), r.restart);
            }
        }
        if k.busy.is_none() && self.is_waiting(&id, vmid) {
            k.busy = Some("Waiting…".into());
        }
        k
    }

    pub(super) fn is_waiting(&self, id: &str, vmid: u32) -> bool {
        self.updating.iter().any(|(i, v)| i == id && *v == vmid)
    }

    // ---- several at once

    pub(super) fn has_updates(&self, id: &str, vmid: u32) -> bool {
        self.target(id, vmid).and_then(|t| self.care.get(&t)).is_some_and(|c| !c.is_busy() && c.report.as_ref().is_some_and(|r| r.updates > Some(0)))
    }

    /// Starts, stops or restarts these. Each server does one after another.
    pub(super) fn power_apps(&mut self, all: Vec<Which>, power: Power) {
        self.notice("", false);
        self.app_failed.clear();
        for which in all {
            let can = self.apps_of(&which.0).and_then(|a| a.iter().find(|a| (a.kind == Kind::Container) == which.1 && a.id == which.2)).is_some_and(|a| a.powers().contains(&power));
            if can {
                self.app_queue.retain(|(w, _)| *w != which);
                self.app_queue.push((which, power));
            }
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

    /// The apps of one server, as the lists show them.
    pub(super) fn seen_apps<'a>(&'a self, s: &'a One) -> Vec<fleet::Seen<'a>> {
        let c = self.care.get(&s.target);
        let Some(apps) = self.apps_of(&s.target) else { return vec![] };
        let ready = !self.is_waiting(&s.id, s.vmid) && c.is_none_or(Care::lets_apps);
        let now = |a: &crawlspace::core::apps::App| {
            let now = c.and_then(|c| c.app.as_ref()).and_then(|(job, _)| match job {
                Job::App(kind, id, power) if *kind == a.kind && *id == a.id => Some(power.now()),
                Job::AppUpdate(id) if a.kind == Kind::Container && *id == a.id => Some("Updating…"),
                _ => None,
            });
            now.or(self.app_queue.iter().any(|((at, container, id), _)| *at == s.target && *container == (a.kind == Kind::Container) && *id == a.id).then_some("Waiting…"))
        };
        apps.iter().map(|a| fleet::Seen { app: a, at: &s.target, on: &s.name, now: now(a), ready, silent: c.is_some_and(|c| c.silent), web: self.has_web(&s.target, a), newer: a.kind == Kind::Container && c.is_some_and(|c| c.newer.contains(&a.id)) }).collect()
    }

    /// A server that did not say yet which apps it has, and why.
    pub(super) fn away(&self, s: &One) -> fleet::Away {
        let c = self.care.get(&s.target);
        let (why, bad) = match self.keys.get(&s.target) {
            Some(KeyState::NotThere) => ("The key of this PC is not on it yet", false),
            Some(KeyState::SudoAsks) => ("sudo asks for a password there", false),
            _ if c.is_some_and(|c| c.is_busy() || c.looking.is_some()) => ("Asking it now", false),
            _ => match c.map(Care::problem).filter(|p| !p.is_empty()) {
                Some(why) => (why, true),
                None => ("It did not answer", false),
            },
        };
        (format!("machine {}", self.place_of(s)), s.name.clone(), why.trim_end_matches('.').into(), bad)
    }

    /// Asks the registries whether the containers have newer images.
    pub(super) fn look_at_images(&mut self, now: bool) {
        for s in self.servers() {
            let Some(c) = self.care.get_mut(&s.target) else { continue };
            let Some(apps) = c.report.as_ref().and_then(|r| r.apps.as_ref()) else { continue };
            if c.newer_at.is_some_and(|t| t.elapsed() < if now { Duration::from_secs(60) } else { IMAGES_EVERY }) {
                continue;
            }
            c.newer_at = Some(Instant::now());
            if self.demo {
                c.newer = apps.iter().filter(|a| a.kind == Kind::Container && a.id.contains("web")).map(|a| a.id.clone()).collect();
                continue;
            }
            let ids: Vec<String> = apps.iter().filter(|a| a.kind == Kind::Container).map(|a| a.id.clone()).collect();
            if ids.is_empty() {
                continue;
            }
            let (target, around) = (s.target.clone(), self.around(&s.id, s.vmid, &s.target, &Job::Check));
            self.rt.spawn(async move {
                let mut all = vec![];
                for id in ids {
                    if let Some(n) = ubuntu::details(&around, Kind::Container, &id, true).await.and_then(|d| d.newer) {
                        all.push((id, n));
                    }
                }
                push(Cmd::Care(target, News::Newer(all)));
            });
        }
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

    pub(super) fn open_mount(&mut self, id: &str, vmid: u32) {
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
    pub(super) fn add_again(&mut self, id: &str, vmid: u32, at: &str) {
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
            News::Newer(all) => {
                for (id, newer) in all {
                    if newer { c.newer.insert(id) } else { c.newer.remove(&id) };
                }
            }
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
                if let (Job::AppUpdate(id), Ok(())) = (&job, &done) {
                    if let Some(c) = self.care.get_mut(&target) {
                        c.newer.remove(id);
                    }
                }
                // (the page of the app says it itself)
                let there = matches!(self.sheets.stack.last(), Some(sheets::At::App(t, ..)) if *t == target);
                if let (Err(why), Job::App(kind, id, _) | Job::AppBoot(kind, id, _), false) = (&done, &job, there) {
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
                        g.set_inside(0);
                    }
                }
                if let (Job::Add(s), Some(w)) = (&job, &self.main) {
                    let g = w.global::<Servers>();
                    g.set_share_message(done.as_ref().err().cloned().unwrap_or_default().into());
                    if done.is_ok() {
                        if g.get_inside() == 1 {
                            g.set_inside(0);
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
        self.look_at_images(false);
        self.show_servers();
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
                (About::Updates, "Installed Updates".to_string())
            }
            Job::Upgrade(to) => (About::Updates, if to.is_empty() { "Upgraded Ubuntu".into() } else { format!("Upgraded to Ubuntu {to}") }),
            Job::Restart | Job::ForceRestart => (About::Machine, "Restarted".into()),
            Job::Apply(d) => (About::Machine, d.title().to_string()),
            Job::TurnOn(_, site) => (About::Updates, format!("Turned On {site}")),
            Job::Add(s) => (About::Share, format!("Mounted {}", s.target())),
            Job::Mount(t) | Job::PutBack(t, _) => (About::Share, format!("Mounted {t}")),
            Job::Remove(t) | Job::ForceRemove(t) => (About::Share, format!("Removed {t}")),
            Job::Replace(t, ..) => (About::Share, format!("Changed {t}")),
            Job::App(kind, id, p) => (About::App, format!("{} {}", match p { Power::Start => "Started", Power::Stop => "Stopped", Power::Restart => "Restarted", Power::Install => "Installed" }, name(id, *kind))),
            Job::AppBoot(kind, id, yes) => (About::App, format!("Turned Start with the Server {} for {}", if *yes { "On" } else { "Off" }, name(id, *kind))),
            Job::AppUpdate(id) => (About::App, format!("Updated {id}")),
            Job::GrowDisk(_) => (About::Disk, "Uses the Larger Disk".into()),
        };
        if let Err(why) = done {
            text = why.clone();
        }
        self.record(about, title, on, text, done.is_err());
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
            (Err(why), _) => self.tell_problem(&format!("The {what} of {name} Failed"), why),
            (Ok(()), Some(r)) => {
                let mut text = r.last.as_ref().map(|w| w.about(&r.system)).unwrap_or(r.system.clone());
                let off: Vec<&str> = r.from.iter().filter(|s| s.by_upgrade).map(|s| s.site.as_str()).collect();
                if *job != Job::Update && !off.is_empty() {
                    text += &format!(". Still off: {}", off.join(", "));
                }
                self.finished(&format!("The {what} of {name} Is Done"), &format!("{text}."));
            }
            _ => {}
        }
    }

    /// Updates all servers, one after another.
    pub(super) fn update_all(&mut self) {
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
    pub(super) fn check_all(&mut self) {
        self.on_entry_click(entry::Click::Refresh);
        self.check_keys(true);
        self.check_servers(true);
    }

    pub fn on_server_click(&mut self, c: ServerClick) {
        match c {
            ServerClick::Share(id, vmid, target, force) => self.start_job(&id, vmid, if force { Job::ForceRemove(target) } else { Job::Remove(target) }),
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
            ServerClick::ChooseOld(i, choice) => self.choose_old(i, choice),
            ServerClick::MoveOld => self.move_old(),
            ServerClick::Added(s) => {
                self.settings.servers.push(s);
                self.save();
                self.check_servers(false);
                self.show_servers();
            }
        }
    }

    /// What a button on the page of an Ubuntu server does. False: it is none of these.
    pub(super) fn server_act(&mut self, who: &(String, u32), key: &str, word: &str) -> bool {
        let (id, vmid) = (who.0.as_str(), who.1);
        let (what, rest) = key.split_once(' ').unwrap_or((key, ""));
        let report = || self.target(id, vmid).and_then(|t| self.care.get(&t)?.report.as_ref());
        let job = match (what, word) {
            ("head", "Mount a Share") => {
                self.open_mount(id, vmid);
                return true;
            }
            ("head", "Show fstab") => {
                if let Some(w) = &self.main {
                    w.global::<Servers>().set_inside(2);
                }
                return true;
            }
            ("had", "Mount Again") => {
                self.add_again(id, vmid, rest);
                return true;
            }
            ("had", _) => {
                if let Some(t) = self.target(id, vmid) {
                    self.forget_share(&t, rest);
                }
                return true;
            }
            ("mount", "Mount") => Job::Mount(rest.into()),
            ("mount", "Remove") => Job::Remove(rest.into()),
            ("mount", "Force") => Job::ForceRemove(rest.into()),
            ("mount", "Change") => {
                self.open_change(id, vmid, rest);
                return true;
            }
            (_, "Check Now") => {
                if let Some(c) = self.target(id, vmid).and_then(|t| self.care.get_mut(&t)) {
                    c.newer_at = None;
                }
                Job::Check
            }
            (_, "Update Now" | "Update") => {
                self.update_these(vec![who.clone()]);
                return true;
            }
            (_, "Upgrade") => match report().map(|r| r.next.clone()).filter(|n| !n.is_empty()) {
                Some(next) => Job::Upgrade(next),
                None => return true,
            },
            ("source", _) => match report().and_then(|r| r.from.iter().find(|f| f.id == rest)).map(|f| f.site.clone()) {
                Some(site) => Job::TurnOn(rest.into(), site),
                None => return true,
            },
            ("difference", _) => {
                let d = rest.parse().ok().and_then(|i| report()?.differences(&self.settings.setup).into_iter().nth(i));
                match (d, self.settings.setup.problem()) {
                    (Some(d), None) => Job::Apply(d),
                    (Some(_), Some(why)) => {
                        self.notice(&format!("The settings for new machines have a mistake. {why}"), true);
                        return true;
                    }
                    _ => return true,
                }
            }
            _ => return false,
        };
        self.start_job(id, vmid, job);
        true
    }

    pub(super) fn forget_server(&mut self, i: u32) {
        if (i as usize) < self.settings.servers.len() {
            self.settings.servers.remove(i as usize);
            self.save();
            if let Some(w) = &self.main {
                w.set_opened(SharedString::new());
            }
        }
        self.show_state();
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
        w.set_share_names(share_names(&rows));
        w.set_shares(ModelRc::new(VecModel::from(rows)));
        w.set_nas(self.settings.nas.as_str().into());
    }

    /// Fills in the page of the machines when it opens.
    pub fn open_servers(&mut self) {
        if let Some(w) = &self.main {
            let g = w.global::<Servers>();
            if g.get_nas().is_empty() {
                g.set_nas(self.settings.nas.as_str().into());
            }
        }
        self.show_keys();
        self.check_keys(false);
        self.check_servers(false);
    }
}

/// The choices below Mounted Shares on the page of a new machine.
fn share_names(all: &[ShareChoice]) -> ModelRc<SharedString> {
    view::strings(["Add a Share".to_string()].into_iter().chain(all.iter().map(|s| s.name.to_string())).chain([OTHER_NAS.to_string()]))
}

/// Asked with their names, as long as those can be read at a glance.
pub(super) fn ask(what: &str, which: &[&str], things: &str) -> Option<String> {
    Some(match which {
        [] => return None,
        [one] => format!("{what} {one}?"),
        [first @ .., last] if which.len() < 5 => format!("{what} {} and {last}?", first.join(", ")),
        _ => format!("{what} {} {things}?", which.len()),
    })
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
        w.set_share_names(share_names(&rows));
        w.set_shares(ModelRc::new(VecModel::from(rows)));
        SharedString::new()
    });
}

/// An app: user@host, whether it is a container, and its id.
pub type Which = (String, bool, String);

pub enum ServerClick {
    PickedShare(String, u32),
    Compare(String, u32),
    Change(String, u32),
    /// Takes a folder off, or by force.
    Share(String, u32, String, bool),
    Mount(String, u32),
    /// Which one, and what it gets.
    ChooseOld(usize, usize),
    MoveOld,
    Added(Server),
}

pub fn wire(w: &MainWindow) {
    let g = w.global::<Servers>();
    let send = |c| click(Click::Server(c));
    g.on_picked_share(move |id, vmid| send(ServerClick::PickedShare(id.into(), vmid as u32)));
    g.on_compare(move |id, vmid| send(ServerClick::Compare(id.into(), vmid as u32)));
    g.on_change(move |id, vmid| send(ServerClick::Change(id.into(), vmid as u32)));
    g.on_share(move |id, vmid, t, how| send(ServerClick::Share(id.into(), vmid as u32, t.into(), how == "Force")));
    g.on_mount(move |id, vmid| send(ServerClick::Mount(id.into(), vmid as u32)));
    g.on_choose_old(move |i, c| send(ServerClick::ChooseOld(i.max(0) as usize, c.max(0) as usize)));
    g.on_move_old(move || send(ServerClick::MoveOld));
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
