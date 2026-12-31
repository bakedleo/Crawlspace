//! The page of the users and groups of a TrueNAS.

use super::*;
use crate::{LevelRow, People, PickRow};
use crawlspace::core::rights::{self, Level, Rights, Who};
use crawlspace::net::nas::Deed;
use slint::Model;

#[derive(Default)]
pub struct State {
    /// The TrueNAS that is shown, by its address.
    on: String,
    rights: Option<Rights>,
    busy: bool,
    problem: String,
    /// The path of the open dataset, and the levels that the user picked. The levels are also for
    /// the reset, which has no path here.
    open: String,
    picked: Vec<(Who, String, Level)>,
    /// Which of the people or groups were on when the page was opened.
    before: Vec<bool>,
}

/// The page that resets permissions (People.form).
const RESET: i32 = 5;

impl State {
    pub fn is_busy(&self) -> bool {
        self.busy
    }
}

pub enum Done {
    Read(String, Result<Box<Rights>, String>),
    /// What was done, for the user, or why not, and what there is now.
    Did(String, Result<String, String>, Option<Box<Rights>>),
}

pub enum Click {
    PickNas,
    Open(String),
    Level(i32, i32),
    SaveLevels,
    Start(i32, i32),
    Picked,
    Reset,
    Save,
    DropMember(i32),
    DropGroup(i32),
    CloseNotice,
}

pub fn wire(w: &MainWindow) {
    let g = w.global::<People>();
    let send = |c| click(super::Click::People(c));
    g.on_pick_nas(move || send(Click::PickNas));
    g.on_open(move |p| send(Click::Open(p.into())));
    g.on_level(move |i, l| send(Click::Level(i, l)));
    g.on_save_levels(move || send(Click::SaveLevels));
    g.on_start(move |f, id| send(Click::Start(f, id)));
    g.on_save(move || send(Click::Save));
    g.on_reset(move || send(Click::Reset));
    g.on_drop_member(move |id| send(Click::DropMember(id)));
    g.on_drop_group(move |id| send(Click::DropGroup(id)));
    g.on_close_notice(move || send(Click::CloseNotice));
    let weak = w.as_weak();
    g.on_pick(move |i, on| {
        let Some(rows) = weak.upgrade().map(|w| w.global::<People>().get_picks()) else { return };
        if let Some(p) = rows.row_data(i as usize) {
            rows.set_row_data(i as usize, PickRow { on, ..p });
            send(Click::Picked);
        }
    });
}

impl App {
    /// The paths of the datasets on the TrueNAS that is shown.
    fn paths(&self) -> Vec<String> {
        self.nas.list.get(&self.people.on).and_then(|o| o.reading.as_ref()).map(|r| r.datasets.iter().filter(|d| !d.path.is_empty() && !d.locked).map(|d| d.path.clone()).collect()).unwrap_or_default()
    }

    pub fn open_people(&mut self) {
        if !self.nas.list.contains_key(&self.people.on) {
            self.people = State { on: self.nas.list.keys().next().cloned().unwrap_or_default(), ..Default::default() };
        }
        if self.demo {
            self.people.rights.get_or_insert_with(rights::demo);
            return self.show_people();
        }
        let on = self.people.on.clone();
        let Some(o) = self.nas.list.get(&on).filter(|_| !self.people.busy) else { return self.show_people() };
        self.people.busy = true;
        let client = o.client.clone();
        self.rt.spawn(async move {
            // (the datasets may be new, too)
            let work = async {
                let r = client.read().await?;
                let paths: Vec<String> = r.datasets.iter().filter(|d| !d.path.is_empty() && !d.locked).map(|d| d.path.clone()).collect();
                push(Cmd::Nas(super::nas::Done::Read(on.clone(), Ok(Box::new(r)))));
                client.rights(&paths).await
            };
            let r = work.await.map(Box::new);
            push(Cmd::People(Done::Read(on, r)));
        });
        self.show_people();
    }

    pub fn show_people(&self) {
        let Some(w) = self.main.as_ref().filter(|w| w.get_page() == 8) else { return };
        let g = w.global::<People>();
        let nases: Vec<&String> = self.nas.list.keys().collect();
        g.set_nas(nases.iter().position(|n| **n == self.people.on).unwrap_or(0) as i32);
        if !g.get_nases().iter().eq(nases.iter().map(|n| SharedString::from(n.as_str()))) {
            g.set_nases(view::strings(nases.into_iter().map(|n| n.as_str())));
        }
        g.set_busy(self.people.busy);
        g.set_problem(self.people.problem.as_str().into());
        g.set_ready(self.people.rights.is_some());
        if g.get_opened() != self.people.open.as_str() {
            g.set_opened(self.people.open.as_str().into());
        }
        let Some(r) = &self.people.rights else { return };
        view::people(&g, r);
        let acl = r.acls.get(&self.people.open);
        let rows: Vec<LevelRow> = self.people.picked.iter().map(|(_, n, l)| LevelRow { name: n.as_str().into(), level: *l as i32 }).collect();
        if !g.get_levels().iter().eq(rows.iter().cloned()) {
            g.set_levels(ModelRc::new(VecModel::from(rows)));
        }
        let picked: Vec<(Who, Level)> = self.people.picked.iter().map(|(w, _, l)| (*w, *l)).collect();
        g.set_levels_warning(r.warning(&self.people.open, &picked).unwrap_or_default().into());
        g.set_changed_levels(acl.is_some_and(|a| self.people.picked.iter().any(|(w, _, l)| a.level(*w) != *l)));
    }

    fn open_rights(&mut self, path: String) {
        let Some(r) = &self.people.rights else { return };
        self.people.picked = r.acls.get(&path).map(|a| r.whom(&path).into_iter().map(|(w, n)| (w, n, a.level(w))).collect()).unwrap_or_default();
        self.people.open = path;
        if let Some(w) = &self.main {
            w.global::<People>().set_all_files(true);
            w.global::<People>().set_message(SharedString::new());
        }
        self.show_people();
    }

    fn do_deed(&mut self, d: Deed, said: String) {
        let on = self.people.on.clone();
        let paths = self.paths();
        let Some(o) = self.nas.list.get(&on).filter(|_| !self.people.busy) else { return };
        self.people.busy = true;
        if self.demo {
            let mut r = self.people.rights.clone().unwrap_or_default();
            made_up(&mut r, &d);
            push(Cmd::People(Done::Did(on, Ok(said), Some(Box::new(r)))));
            return self.show_people();
        }
        let client = o.client.clone();
        self.rt.spawn(async move {
            let (done, r) = client.deed(&d, &paths).await;
            push(Cmd::People(Done::Did(on, done.map(|_| said), r.map(Box::new))));
        });
        self.show_people();
    }

    pub fn on_people(&mut self, d: Done) {
        match d {
            Done::Read(on, r) if on == self.people.on => {
                self.people.busy = false;
                match r {
                    Ok(r) => {
                        self.people.rights = Some(*r);
                        self.people.problem.clear();
                    }
                    Err(why) => self.people.problem = why,
                }
            }
            Done::Did(on, done, r) if on == self.people.on => {
                self.people.busy = false;
                if let Some(r) = r {
                    self.people.rights = Some(*r);
                }
                let Some(w) = &self.main else { return };
                let g = w.global::<People>();
                match done {
                    Ok(said) => {
                        g.set_form(0);
                        g.set_password(SharedString::new());
                        g.set_notice(said.into());
                        g.set_notice_bad(false);
                        self.people.open.clear();
                    }
                    Err(why) => {
                        log::warn!("TrueNAS: users and rights: {why}");
                        if g.get_form() != 0 || !self.people.open.is_empty() {
                            g.set_message(why.into());
                        } else {
                            g.set_notice(why.into());
                            g.set_notice_bad(true);
                        }
                    }
                }
            }
            _ => {}
        }
        self.show_people();
    }

    pub fn on_people_click(&mut self, c: Click) {
        match c {
            Click::PickNas => {
                let Some(w) = &self.main else { return };
                let i = w.global::<People>().get_nas().max(0) as usize;
                if let Some(on) = self.nas.list.keys().nth(i).cloned() {
                    self.people = State { on, ..Default::default() };
                    self.open_people();
                }
            }
            Click::Open(path) => self.open_rights(path),
            Click::Level(i, l) => {
                if let Some(p) = self.people.picked.get_mut(i.max(0) as usize) {
                    p.2 = Level::from_index(l);
                }
                self.show_people();
            }
            Click::SaveLevels => {
                let Some(acl) = self.people.rights.as_ref().and_then(|r| r.acls.get(&self.people.open)) else { return };
                let changed = self.people.picked.iter().any(|(w, _, l)| acl.level(*w) != *l);
                // (the servers always, so that they keep theirs when the groups change)
                let new: Vec<(Who, Level)> = self.people.picked.iter().filter(|(w, _, l)| acl.level(*w) != *l || matches!(w, Who::Servers(..))).map(|(w, _, l)| (*w, *l)).collect();
                let all = self.main.as_ref().is_some_and(|w| w.global::<People>().get_all_files());
                let path = self.people.open.clone();
                // (also without a change: files from before may not have these permissions yet)
                if changed || all {
                    self.do_deed(Deed::Rights(path.clone(), new, all), format!("The permissions of {path} are changed."));
                }
            }
            Click::Start(form, id) => {
                let (Some(w), Some(r)) = (&self.main, &self.people.rights) else { return };
                let g = w.global::<People>();
                let m = r.members.iter().find(|m| m.id == id as i64 && form == 3);
                let x = r.groups.iter().find(|x| x.id == id as i64 && form == 4);
                g.set_member(id);
                g.set_admin(m.is_some_and(|m| m.admin) || x.is_some_and(|x| x.admin));
                g.set_name(m.map(|m| m.name.as_str()).or(x.map(|x| x.name.as_str())).unwrap_or_default().into());
                g.set_full_name(SharedString::new());
                g.set_password(SharedString::new());
                g.set_signs_in(true);
                g.set_message(SharedString::new());
                let row = |id: i64, name: &str, on| PickRow { id: id as i32, name: name.into(), on, ..Default::default() };
                let picks: Vec<PickRow> = match form {
                    2 | 4 => r.members.iter().filter(|m| !m.admin).map(|m| row(m.id, &m.name, x.is_some_and(|x| m.groups.contains(&x.id)))).collect(),
                    RESET => r.acls.keys().enumerate().map(|(i, p)| PickRow { details: r.summary(p).into(), ..row(i as i64, p.strip_prefix("/mnt/").unwrap_or(p), false) }).collect(),
                    _ => r.groups.iter().filter(|x| !m.is_some_and(|m| m.admin) || !x.admin).map(|x| row(x.id, &x.name, m.is_some_and(|m| m.groups.contains(&x.id)))).collect(),
                };
                self.people.before = picks.iter().map(|p| p.on).collect();
                g.set_picks(ModelRc::new(VecModel::from(picks)));
                g.set_changed_picks(false);
                self.people.open.clear();
                self.people.picked = if form == RESET { r.everyone().into_iter().map(|(w, n)| (w, n, Level::None)).collect() } else { vec![] };
                g.set_form(form);
                self.show_people();
            }
            Click::Picked => {
                if let Some(w) = &self.main {
                    let g = w.global::<People>();
                    g.set_changed_picks(g.get_picks().iter().map(|p| p.on).ne(self.people.before.iter().copied()));
                    g.set_message(SharedString::new());
                }
            }
            Click::Reset => {
                let (Some(w), Some(r)) = (&self.main, &self.people.rights) else { return };
                let paths: Vec<String> = w.global::<People>().get_picks().iter().zip(r.acls.keys()).filter(|(p, _)| p.on).map(|(_, path)| path.clone()).collect();
                let new: Vec<(Who, Level)> = self.people.picked.iter().map(|(w, _, l)| (*w, *l)).collect();
                if paths.is_empty() {
                    return;
                }
                let lost: Vec<&str> = paths.iter().filter(|p| r.unknown_servers(p)).map(|p| p.trim_start_matches("/mnt/")).collect();
                let mut said = if paths.len() == 1 { format!("The permissions of {} are reset.", paths[0].trim_start_matches("/mnt/")) } else { format!("The permissions of {} datasets are reset.", paths.len()) };
                if !lost.is_empty() {
                    said += &format!(" Servers use {} by NFS as a user that this TrueNAS does not know. Open it on the Shares page and pick Servers (Automatic) for Files Belong To.", lost.join(" and "));
                }
                self.do_deed(Deed::Reset(paths, new), said);
            }
            Click::Save => self.save_person(),
            Click::DropMember(id) => {
                let Some(m) = self.people.rights.as_ref().and_then(|r| r.members.iter().find(|m| m.id == id as i64 && !m.admin)) else { return };
                let (id, said) = (m.id, format!("{} is deleted.", m.name));
                self.do_deed(Deed::DropMember(id), said);
            }
            Click::DropGroup(id) => {
                let Some(x) = self.people.rights.as_ref().and_then(|r| r.groups.iter().find(|x| x.id == id as i64)) else { return };
                let (id, said) = (x.id, format!("The group {} is deleted.", x.name));
                self.do_deed(Deed::DropGroup(id), said);
            }
            Click::CloseNotice => {
                if let Some(w) = &self.main {
                    w.global::<People>().set_notice(SharedString::new());
                }
            }
        }
    }

    fn save_person(&mut self) {
        let (Some(w), Some(r)) = (&self.main, &self.people.rights) else { return };
        let g = w.global::<People>();
        let name = g.get_name().trim().to_string();
        let password = g.get_password().to_string();
        let picked: Vec<i64> = g.get_picks().iter().filter(|p| p.on).map(|p| p.id as i64).collect();
        let form = g.get_form();
        let problem = match form {
            1 | 2 => rights::name_problem(r, &name, form == 2),
            _ => None,
        };
        let problem = problem.or((form == 1 && g.get_signs_in() && password.is_empty()).then_some("Type a password for signing in from Windows."));
        g.set_message(problem.unwrap_or_default().into());
        if problem.is_some() {
            return;
        }
        let (deed, said) = match form {
            1 if g.get_signs_in() => (Deed::AddMember { name: name.clone(), full_name: g.get_full_name().trim().into(), password, groups: picked }, format!("{name} is added.")),
            1 => (Deed::AddOwner { name: name.clone(), groups: picked }, format!("{name} is added.")),
            2 => (Deed::AddGroup(name.clone(), picked), format!("The group {name} is added.")),
            4 => (Deed::EditGroup { id: g.get_member() as i64, join: picked, leave: g.get_picks().iter().filter(|p| !p.on).map(|p| p.id as i64).collect() }, format!("{name} is changed.")),
            _ => {
                let Some(m) = r.members.iter().find(|m| m.id == g.get_member() as i64) else { return };
                let leave = g.get_picks().iter().filter(|p| !p.on).map(|p| p.id as i64).collect();
                // (the password of an admin is changed in TrueNAS)
                (Deed::EditMember { id: m.id, join: picked, leave, password: if m.admin { String::new() } else { password } }, format!("{name} is changed."))
            }
        };
        self.do_deed(deed, said);
    }
}

/// What it does to the made-up users of the demo.
fn made_up(r: &mut Rights, d: &Deed) {
    let id = 1 + r.members.iter().map(|m| m.id).chain(r.groups.iter().map(|g| g.id)).max().unwrap_or(0);
    let member = |name: &str, groups: &[i64], smb| rights::Member { id, name: name.into(), smb, groups: groups.to_vec(), ..Default::default() };
    match d {
        Deed::Rights(path, new, _) => {
            if let Some(a) = r.acls.get_mut(path) {
                a.acl = Some(a.with(new));
            }
        }
        Deed::AddMember { name, groups, .. } => r.members.push(member(name, groups, true)),
        Deed::AddOwner { name, groups } => r.members.push(member(name, groups, false)),
        Deed::EditMember { id, join, leave, .. } => r.members.iter_mut().filter(|m| m.id == *id).for_each(|m| {
            m.groups.retain(|g| !leave.contains(g) && !join.contains(g));
            m.groups.extend(join);
        }),
        Deed::DropMember(id) => r.members.retain(|m| m.id != *id),
        Deed::AddGroup(name, users) => {
            r.groups.push(rights::Group { id, gid: 3000 + id, name: name.clone(), admin: false });
            r.members.iter_mut().filter(|m| users.contains(&m.id)).for_each(|m| m.groups.push(id));
        }
        Deed::EditGroup { id, join, leave } => r.members.iter_mut().for_each(|m| {
            m.groups.retain(|g| g != id || !leave.contains(&m.id));
            if join.contains(&m.id) && !m.groups.contains(id) {
                m.groups.push(*id);
            }
        }),
        Deed::Reset(paths, new) => {
            for (path, a) in r.acls.iter_mut().filter(|(p, _)| paths.contains(p)) {
                let mut all = new.clone();
                all.extend(r.servers.iter().filter(|s| s.path == *path).filter_map(|s| Some((s.who()?, s.need()))));
                a.acl = Some(a.fresh(&all));
            }
        }
        Deed::DropGroup(id) => r.groups.retain(|g| g.id != *id),
    }
}
