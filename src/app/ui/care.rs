//! The page of the Ubuntu servers: which there are, what is known of each, and the jobs on them.

use super::*;
use crate::{AppRow, Apps, DifferenceRow, ServerRow, Servers, ShareChoice, ShareRow, SourceRow};
use crawlspace::core::apps::{Kind, Power, State};
use crawlspace::core::settings::{NasShare, Server};
use crawlspace::core::ubuntu::{folder_for, MountState, Report, Share};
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
    /// When it was checked, such as "14:05".
    at: String,
    busy: Option<String>,
    /// How far the updates or the upgrade are that run now.
    doing: Option<Progress>,
    problem: String,
    /// The apps are being looked at.
    looking: bool,
}

impl Care {
    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }
}

pub enum News {
    Busy(Told),
    Done(Job, Result<(), String>, Option<Box<Report>>),
    /// What a comparison of the open share with this one found.
    Compared(String, Result<(String, bool), String>),
    /// The apps as they are now, if the server said.
    Apps(Option<Vec<crawlspace::core::apps::App>>),
}

/// A server on the page: where it comes from, its name, and user@host.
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

    pub fn show_servers(&self) {
        let Some(w) = self.main.as_ref().filter(|w| w.get_page() == 6) else { return };
        let g = w.global::<Servers>();
        let servers = self.servers();
        g.set_can_update_all(self.updating.is_empty() && servers.iter().any(|s| self.care.get(&s.target).is_some_and(|c| c.busy.is_none() && c.report.as_ref().is_some_and(|r| r.updates > Some(0)))));
        let rows: Vec<ServerRow> = servers.iter().map(|s| self.server_row(s)).collect();
        let keep = |was: &ServerRow, new: ServerRow| ServerRow {
            shares: view::renew(&was.shares, new.shares.iter().collect(), |a, b| a.target == b.target, |_, r| r).unwrap_or(was.shares.clone()),
            sources: view::renew(&was.sources, new.sources.iter().collect(), |a, b| a.site == b.site && a.id == b.id, |_, r| r).unwrap_or(was.sources.clone()),
            apps: view::renew(&was.apps, new.apps.iter().collect(), |a, b| a.id == b.id && a.container == b.container, |_, r| r).unwrap_or(was.apps.clone()),
            differences: view::renew(&was.differences, new.differences.iter().collect(), |a, b| a.title == b.title, |_, r| r).unwrap_or(was.differences.clone()),
            ..new
        };
        use slint::Model;
        if let Some(all) = view::renew(&g.get_rows(), rows, |a, b| a.whole == b.whole && a.vmid == b.vmid, keep) {
            g.set_rows(all);
        }
    }

    fn server_row(&self, s: &One) -> ServerRow {
        let none = Care::default();
        let c = self.care.get(&s.target).unwrap_or(&none);
        let waiting = self.updating.iter().any(|(id, vmid)| *id == s.id && *vmid == s.vmid);
        let report = c.report.as_ref();
        let updates = report.and_then(|r| r.updates);
        let (state, text) = match (&c.busy, report) {
            (Some(b), _) => (1, b.as_str()),
            _ if waiting => (1, "Waiting…"),
            _ if !c.problem.is_empty() => (2, "Problem"),
            (_, None) => (3, "Not checked"),
            (_, Some(r)) if r.upgrading => (1, "Upgrading"),
            (_, Some(r)) if r.updates.is_none() => (2, "Problem"),
            (_, Some(r)) if r.updates > Some(0) => (1, "Updates"),
            (_, Some(r)) if r.restart => (1, "Restart"),
            _ => (0, "Up to date"),
        };
        let mut details = match report {
            _ if c.doing.is_some() => c.doing.as_ref().map(|p| p.step.clone()).unwrap_or_default(),
            Some(r) if !r.note.is_empty() => r.note.trim_end_matches('.').to_string(),
            Some(r) => format!("{}. {}. Checked {}", r.system, r.about(), c.at),
            None => s.target.clone(),
        };
        if s.id == OWN {
            details += ". Not on Proxmox";
        } else {
            details += &format!(". {}", s.place);
        }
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
        let app = |a: &crawlspace::core::apps::App| {
            let word = |i| a.powers().get(i).map(|p: &Power| p.word()).unwrap_or_default().into();
            AppRow {
                id: a.id.as_str().into(),
                container: a.kind == Kind::Container,
                name: a.name().into(),
                about: a.details().into(),
                state: match a.state {
                    State::On if !a.sick => 0,
                    State::Failed => 2,
                    State::Off => 3,
                    _ => 1,
                },
                state_text: a.state_text().into(),
                first: word(0),
                second: word(1),
            }
        };
        let apps = report.and_then(|r| r.apps.as_ref());
        let last = report.and_then(|r| r.last.as_ref()).filter(|w| w.end > 0);
        ServerRow {
            doing: c.doing.as_ref().map(|p| p.step.as_str()).unwrap_or_default().into(),
            log: c.doing.as_ref().map(|p| p.lines.as_str()).unwrap_or_default().into(),
            last: last.map(Work::title).unwrap_or_default().into(),
            last_about: last.map(|w| w.about(&when(w.end))).unwrap_or_default().into(),
            last_kept: last.map(|w| w.kept.join("\n")).unwrap_or_default().into(),
            last_log: last.map(|w| w.log.as_str()).unwrap_or_default().into(),
            last_packages: last.map(Work::packages).unwrap_or_default().into(),
            sources: ModelRc::new(VecModel::from(report.map(|r| r.from.iter().map(source).collect::<Vec<_>>()).unwrap_or_default())),
            apps_known: apps.is_some(),
            apps: ModelRc::new(VecModel::from(apps.map(|a| a.iter().map(app).collect::<Vec<_>>()).unwrap_or_default())),
            whole: self.whole(&s.id).into(),
            host: s.id.as_str().into(),
            vmid: s.vmid as i32,
            name: s.name.as_str().into(),
            details: details.into(),
            state,
            state_text: text.into(),
            problem: c.problem.as_str().into(),
            busy: c.busy.is_some() || waiting,
            checked: report.is_some(),
            own: s.id == OWN,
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
        if care.busy.is_some() {
            return;
        }
        care.busy = Some(job.busy());
        care.problem.clear();
        if self.demo {
            let mut r = care.report.clone().unwrap_or_else(|| ubuntu::demo(&target, &self.settings.setup));
            care.doing = ubuntu::made_up_progress(&job);
            slint::Timer::single_shot(Duration::from_millis(if care.doing.is_some() { 6000 } else { 1200 }), {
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
            let say = |s: Told| push(Cmd::Care(target.clone(), News::Busy(s)));
            let (done, report) = ubuntu::run(job.clone(), &around, say).await;
            push(Cmd::Care(target, News::Done(job, done, report.map(Box::new))));
        });
        self.show_servers();
    }

    /// Looks at the apps of the server whose page is open. Its buttons stay as they are meanwhile.
    fn look_at_apps(&mut self, id: &str, vmid: u32) {
        let Some(target) = self.target(id, vmid) else { return };
        let Some(c) = self.care.get_mut(&target).filter(|c| c.busy.is_none() && !c.looking && c.report.as_ref().is_some_and(|r| r.apps.is_some())) else { return };
        if self.demo {
            return;
        }
        c.looking = true;
        let around = self.around(id, vmid, &target, &Job::Check);
        self.rt.spawn(async move {
            let apps = ubuntu::apps(&around).await;
            push(Cmd::Care(target, News::Apps(apps)));
        });
    }

    pub(super) fn around(&self, id: &str, vmid: u32, target: &str, job: &Job) -> Around {
        let report = self.care.get(target).and_then(|c| c.report.as_ref());
        let nas = match job {
            Job::Replace(_, s) | Job::Add(s) => self.nas.list.values().map(|o| &o.client).find(|n| n.host().eq_ignore_ascii_case(&s.server)).cloned(),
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

    // ---- another share at the same folder

    fn open_change(&mut self, id: &str, vmid: u32, at: &str) {
        let (Some(target), Some(w)) = (self.target(id, vmid), &self.main) else { return };
        let Some(m) = self.care.get(&target).and_then(|c| c.report.as_ref()).and_then(|r| r.mounts.iter().find(|m| m.target == at)) else { return };
        let g = w.global::<Servers>();
        let now = m.source.replace(r"\040", " ");
        let all: Vec<String> = self.nas_shares().iter().map(|s| format!("{}:{}", s.server, s.path)).filter(|s| !s.eq_ignore_ascii_case(&now)).collect();
        g.set_choices(view::strings(["Pick a share".to_string()].into_iter().chain(all)));
        g.set_choice(0);
        g.set_changing(at.into());
        g.set_change_now(now.into());
        g.set_change_read_only(m.read_only);
        g.set_compared(SharedString::new());
        g.set_share_message(SharedString::new());
        g.set_inside(3);
    }

    /// The share that is picked on that page.
    fn new_share(&self) -> Option<(String, Share)> {
        use slint::Model;
        let g = self.main.as_ref()?.global::<Servers>();
        let picked = g.get_choices().row_data(g.get_choice().max(0) as usize).filter(|_| g.get_choice() > 0)?;
        let (server, path) = picked.split_once(':')?;
        Some((g.get_changing().into(), Share { server: server.into(), path: path.into(), name: "x".into(), read_only: g.get_change_read_only() }))
    }

    fn compare(&mut self, id: &str, vmid: u32) {
        let (Some(target), Some(w)) = (self.target(id, vmid), &self.main) else { return };
        let g = w.global::<Servers>();
        g.set_compared_bad(false);
        let Some((at, share)) = self.new_share() else { return g.set_compared(SharedString::new()) };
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
                c.looking = false;
                // (a job that began meanwhile tells it itself)
                if let (Some(now), Some(r), None) = (now, &mut c.report, &c.busy) {
                    r.apps = Some(now);
                }
            }
            News::Done(Job::App(..), done, now) => {
                c.busy = None;
                if let (Some(now), Some(r)) = (now, &mut c.report) {
                    r.apps = now.apps;
                }
                c.problem = done.err().unwrap_or_default();
            }
            News::Busy(Told::Step(s)) => (c.busy, c.doing) = (Some(s), None),
            News::Busy(Told::Progress(p)) => c.doing = Some(p),
            News::Done(job, done, report) => {
                (c.busy, c.doing) = (None, None);
                let running = report.as_ref().is_some_and(|r| r.upgrading);
                let seen = report.clone();
                if let Some(r) = report {
                    c.report = Some(*r);
                    c.at = chrono::Local::now().format("%H:%M").to_string();
                }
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
                        g.set_inside(0);
                        g.set_path(SharedString::new());
                        g.set_name(SharedString::new());
                        self.settings.nas = s.server.clone();
                        let s = s.clone();
                        self.remember_share(&s);
                    }
                }
                if job == Job::Update {
                    self.next_update(done.is_ok());
                }
                if let Some(r) = seen {
                    self.seen(&target, &r);
                    self.same_system(&target, &r.system);
                    self.warn(&target);
                }
                self.server_done(&target, &done);
                match &job {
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
        self.show_servers();
    }

    /// The shares and drives as they were seen in the background.
    pub fn care_seen(&mut self, target: &str, r: &Report) {
        if self.nas.is_open() || self.nas.is_busy() {
            return;
        }
        if let Some(c) = self.care.get_mut(target).filter(|c| c.busy.is_none()) {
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
        self.updating = self.servers().into_iter().filter(|s| self.care.get(&s.target).and_then(|c| c.report.as_ref()).is_some_and(|r| r.updates > Some(0))).map(|s| (s.id, s.vmid)).collect();
        if !self.updating.is_empty() {
            let (id, vmid) = self.updating.remove(0);
            self.start_job(&id, vmid, Job::Update);
        }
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

    pub fn on_server_click(&mut self, c: ServerClick) {
        match c {
            ServerClick::Check(id, vmid) => self.start_job(&id, vmid, Job::Check),
            ServerClick::CheckAll => self.check_servers(true),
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
                    _ => return,
                };
                self.start_job(&id, vmid, job);
            }
            ServerClick::App(id, vmid, container, app, action) => {
                if let Some(power) = Power::of(&action) {
                    self.start_job(&id, vmid, Job::App(if container { Kind::Container } else { Kind::Service }, app, power));
                }
            }
            ServerClick::LookAtApps(id, vmid) => self.look_at_apps(&id, vmid),
            ServerClick::OpenChange(id, vmid, at) => self.open_change(&id, vmid, &at),
            ServerClick::OpenMount(id, vmid) => self.open_mount(&id, vmid),
            ServerClick::PickedShare(id, vmid) => self.picked_share(&id, vmid),
            ServerClick::Compare(id, vmid) => self.compare(&id, vmid),
            ServerClick::Change(id, vmid) => {
                let (Some((at, share)), Some(w)) = (self.new_share(), &self.main) else { return };
                let why = share.problem().unwrap_or_default();
                w.global::<Servers>().set_share_message(why.into());
                if why.is_empty() {
                    self.start_job(&id, vmid, Job::Replace(at, share));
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

    /// Fills in the page when it opens.
    pub fn open_servers(&mut self) {
        if let Some(w) = &self.main {
            let g = w.global::<Servers>();
            g.set_snapshot(!self.settings.no_snapshots);
            if g.get_nas().is_empty() {
                g.set_nas(self.settings.nas.as_str().into());
            }
        }
        self.check_servers(false);
    }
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

pub enum ServerClick {
    Check(String, u32),
    CheckAll,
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
    Mount(String, u32),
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
    apps.on_look(move |id, vmid| send(ServerClick::LookAtApps(id.into(), vmid as u32)));
    g.on_check_all(move || send(ServerClick::CheckAll));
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
