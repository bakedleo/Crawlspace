//! The page of the people and groups, the same on all TrueNAS servers.

use super::*;
use crate::{People, PickRow};
use crawlspace::core::accounts::{self, Account, All};
use crawlspace::core::rights::{Level, Member, Rights, Who};
use crawlspace::net::nas::{Deed, Join};
use slint::Model;
use std::collections::BTreeMap;

#[derive(Default)]
pub struct State {
    /// What there is on each TrueNAS that answers.
    all: All,
    /// Why the others don't.
    problems: BTreeMap<String, String>,
    reading: Vec<String>,
    work: Option<Work>,
    /// The TrueNAS and the path of the open dataset, and the levels that the user picked. The
    /// levels are also for the reset, which has only names.
    open: (String, String),
    picked: Vec<(Option<Who>, String, Level)>,
    /// Whose files there are on each TrueNAS, for the numbers of deleted ones, and why not.
    files: BTreeMap<String, Result<Vec<accounts::Files>, String>>,
    /// Which of the people or groups were on when the page was opened.
    before: Vec<bool>,
}

/// Something that is being done on one or more servers.
struct Work {
    waiting: Vec<String>,
    good: usize,
    bad: Vec<String>,
    said: String,
}

const SNAPSHOT: &str = " TrueNAS has a snapshot from before, with crawlspace-before in its name.";

/// The page that resets permissions (People.form).
const RESET: i32 = 5;
/// The one with the numbers of deleted people and groups.
const NUMBERS: i32 = 6;

impl State {
    /// Another TrueNAS may get this name.
    pub fn forget(&mut self, address: &str) {
        self.all.remove(address);
        self.problems.remove(address);
        self.files.remove(address);
        self.reading.retain(|a| a != address);
        if self.open.0 == address {
            self.open = Default::default();
        }
    }

    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }
}

pub enum Done {
    Read(String, Result<Box<Rights>, String>),
    Files(String, Result<Vec<accounts::Files>, String>),
    /// What was done on this server or why not, and what there is now.
    Did(String, Result<(), String>, Option<Box<Rights>>),
}

pub enum Click {
    /// The TrueNAS and the path, or "" for none.
    Open(String),
    Level(i32, i32),
    SaveLevels,
    /// The form, and the name of whom it is about.
    Start(i32, String),
    Picked,
    Reset,
    Save,
    Renumber,
    DropMember(String),
    DropGroup(String),
    /// Lets a number be given again.
    Free(i32),
    CloseNotice,
}

pub fn wire(w: &MainWindow) {
    let g = w.global::<People>();
    let send = |c| click(super::Click::People(c));
    g.on_open(move |p| send(Click::Open(p.into())));
    g.on_level(move |i, l| send(Click::Level(i, l)));
    g.on_save_levels(move || send(Click::SaveLevels));
    g.on_start(move |f, name| send(Click::Start(f, name.into())));
    g.on_save(move || send(Click::Save));
    g.on_renumber(move || send(Click::Renumber));
    g.on_free(move |n| send(Click::Free(n)));
    g.on_reset(move || send(Click::Reset));
    g.on_drop_member(move |name| send(Click::DropMember(name.into())));
    g.on_drop_group(move |name| send(Click::DropGroup(name.into())));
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
    /// The paths of the datasets on a TrueNAS.
    fn paths(&self, address: &str) -> Vec<String> {
        self.nas.list.get(address).and_then(|o| o.reading.as_ref()).map(|r| r.datasets.iter().filter(|d| !d.path.is_empty() && !d.locked && !d.read_only).map(|d| d.path.clone()).collect()).unwrap_or_default()
    }

    pub fn open_people(&mut self) {
        let there: Vec<String> = self.nas.list.keys().cloned().collect();
        self.people.all.retain(|a, _| there.contains(a));
        self.people.problems.retain(|a, _| there.contains(a));
        if self.demo {
            if self.people.all.is_empty() {
                self.people.all = accounts::demo();
                self.people.all.retain(|a, _| there.contains(a));
            }
            return self.show_people();
        }
        if self.people.work.is_none() {
            for (on, o) in &self.nas.list {
                if self.people.reading.contains(on) {
                    continue;
                }
                self.people.reading.push(on.clone());
                let (on, client) = (on.clone(), o.client.clone());
                self.rt.spawn(async move {
                    // (the datasets may be new, too)
                    let work = async {
                        let r = client.read().await?;
                        let paths: Vec<String> = r.datasets.iter().filter(|d| !d.path.is_empty() && !d.locked && !d.read_only).map(|d| d.path.clone()).collect();
                        push(Cmd::Nas(super::nas::Done::Read(on.clone(), Ok(Box::new(r)))));
                        client.rights(&paths).await
                    };
                    let r = work.await.map(Box::new);
                    push(Cmd::People(Done::Read(on, r)));
                });
            }
        }
        self.show_people();
    }

    pub fn show_people(&self) {
        let Some(w) = self.main.as_ref().filter(|w| w.get_page() == 8) else { return };
        let g = w.global::<People>();
        let p = &self.people;
        g.set_servers(self.nas.list.len() as i32);
        g.set_busy(p.work.is_some());
        let problems: Vec<String> = p.problems.iter().map(|(a, why)| format!("{a}: {why} What you change here is not changed there until it answers.")).collect();
        g.set_problem(problems.join("\n").into());
        g.set_ready(!p.all.is_empty());
        let open = if p.open.1.is_empty() { String::new() } else { format!("{}|{}", p.open.0, p.open.1) };
        if g.get_opened() != open.as_str() {
            g.set_opened(open.into());
        }
        view::people(&g, &p.all);
        let gone = accounts::gone(&p.all, self.given());
        g.set_gone(gone.len() as i32);
        if g.get_form() == NUMBERS {
            view::numbers(&g, &p.all, &p.files, &gone);
        }
        let rows = view::levels(&p.all, &p.open.0, &p.open.1, &p.picked);
        if !g.get_levels().iter().eq(rows.iter().cloned()) {
            g.set_levels(ModelRc::new(VecModel::from(rows)));
        }
        let r = p.all.get(&p.open.0);
        let picked: Vec<(Who, Level)> = p.picked.iter().filter_map(|(w, _, l)| Some(((*w)?, *l))).collect();
        g.set_strangers(r.and_then(|r| r.strangers(&p.open.1)).unwrap_or_default().into());
        g.set_levels_warning(r.and_then(|r| r.warning(&p.open.1, &picked)).unwrap_or_default().into());
        g.set_changed_levels(r.and_then(|r| r.acls.get(&p.open.1)).is_some_and(|a| picked.iter().any(|(w, l)| a.level(*w) != *l)));
    }

    fn given(&self) -> accounts::Given<'_> {
        accounts::Given { last_person: self.settings.last_number, last_group: self.settings.last_group, freed: &self.settings.freed }
    }

    /// The numbers that were set free and that no file has, as far as every TrueNAS said so.
    fn unused(&self) -> Vec<i64> {
        let none = |n: i64| self.people.all.keys().all(|on| matches!(self.people.files.get(on), Some(Ok(f)) if !f.iter().any(|f| f.number == n && f.files > 0)));
        self.settings.freed.iter().copied().filter(|n| none(*n)).collect()
    }

    /// Asks every TrueNAS whose files it has.
    fn count_files(&mut self) {
        self.people.files.clear();
        for on in self.people.all.keys().cloned().collect::<Vec<_>>() {
            if self.demo {
                let some = accounts::Files { number: accounts::FIRST, dataset: "tank/photos".into(), files: 312 };
                self.people.files.insert(on.clone(), Ok(if on == "truenas.home.arpa" { vec![some] } else { vec![] }));
                continue;
            }
            let paths = self.paths(&on);
            let Some(client) = self.nas.list.get(&on).map(|o| o.client.clone()) else { continue };
            self.rt.spawn(async move {
                let r = client.files(&paths).await;
                push(Cmd::People(Done::Files(on, r)));
            });
        }
    }

    fn open_rights(&mut self, key: String) {
        let (on, path) = key.split_once('|').unwrap_or_default();
        let found = self.people.all.get(on).and_then(|r| Some((r, r.acls.get(path)?)));
        self.people.picked = found.map(|(r, a)| r.whom(path).into_iter().map(|(w, n)| (Some(w), n, a.level(w))).collect()).unwrap_or_default();
        self.people.open = (on.into(), path.into());
        if let Some(w) = &self.main {
            w.global::<People>().set_all_files(true);
            w.global::<People>().set_message(SharedString::new());
        }
        self.show_people();
    }

    /// Does something on each of these servers, at the same time.
    fn do_deeds(&mut self, all: Vec<(String, Deed)>, said: String) {
        if self.people.work.is_some() || all.is_empty() {
            return;
        }
        self.people.work = Some(Work { waiting: all.iter().map(|(on, _)| on.clone()).collect(), good: 0, bad: vec![], said });
        for (on, d) in all {
            if self.demo {
                let mut r = self.people.all.get(&on).cloned().unwrap_or_default();
                made_up(&mut r, &d);
                push(Cmd::People(Done::Did(on, Ok(()), Some(Box::new(r)))));
                continue;
            }
            let paths = self.paths(&on);
            let Some(client) = self.nas.list.get(&on).map(|o| o.client.clone()) else {
                push(Cmd::People(Done::Did(on, Err("It is not connected any more.".into()), None)));
                continue;
            };
            self.rt.spawn(async move {
                let (done, r) = client.deed(&d, &paths).await;
                push(Cmd::People(Done::Did(on, done, r.map(Box::new))));
            });
        }
        self.show_people();
    }

    pub fn on_people(&mut self, d: Done) {
        match d {
            Done::Read(on, r) => {
                self.people.reading.retain(|a| *a != on);
                // (what was read while something changes is old already)
                if self.nas.list.contains_key(&on) && self.people.work.is_none() {
                    match r {
                        Ok(r) => {
                            self.people.problems.remove(&on);
                            self.people.all.insert(on, *r);
                        }
                        Err(why) => {
                            self.people.all.remove(&on);
                            self.people.problems.insert(on, why);
                        }
                    }
                }
            }
            Done::Files(on, r) => {
                self.people.files.insert(on, r);
            }
            Done::Did(on, done, r) => {
                if let Some(r) = r {
                    self.people.all.insert(on.clone(), *r);
                }
                let several = self.nas.list.len() > 1;
                let Some(work) = &mut self.people.work else { return };
                work.waiting.retain(|a| *a != on);
                match done {
                    Ok(()) => work.good += 1,
                    Err(why) => {
                        log::warn!("TrueNAS: users and rights: {why}");
                        work.bad.push(if several { format!("Not done on {on}: {why}") } else { why });
                    }
                }
                if work.waiting.is_empty() {
                    let work = self.people.work.take().unwrap();
                    self.worked(work);
                }
            }
        }
        self.show_people();
    }

    fn worked(&mut self, work: Work) {
        let Some(w) = &self.main else { return };
        let g = w.global::<People>();
        let bad = work.bad.join(" ");
        // (somebody that only the TrueNAS itself shows can have the number, too)
        if matches!(g.get_form(), 3 | 4) && bad.contains("press Give a New Number") {
            g.set_clash(true);
            return g.set_message(bad.into());
        }
        if work.good == 0 && (g.get_form() != 0 || !self.people.open.1.is_empty()) {
            return g.set_message(bad.into());
        }
        g.set_password(SharedString::new());
        g.set_form(0);
        self.people.open = Default::default();
        let text = match (work.good, bad.is_empty()) {
            (0, _) => bad.clone(),
            (_, true) => work.said,
            _ => format!("{} {bad}", work.said),
        };
        g.set_notice(text.into());
        g.set_notice_bad(!bad.is_empty());
    }

    pub fn on_people_click(&mut self, c: Click) {
        match c {
            Click::Open(key) => self.open_rights(key),
            Click::Level(i, l) => {
                if let Some(p) = self.people.picked.get_mut(i.max(0) as usize) {
                    p.2 = Level::from_index(l);
                }
                self.show_people();
            }
            Click::SaveLevels => {
                let (on, path) = self.people.open.clone();
                let Some(acl) = self.people.all.get(&on).and_then(|r| r.acls.get(&path)) else { return };
                let picked: Vec<(Who, Level)> = self.people.picked.iter().filter_map(|(w, _, l)| Some(((*w)?, *l))).collect();
                let changed = picked.iter().any(|(w, l)| acl.level(*w) != *l);
                // (the servers always, so that they keep theirs when others change)
                let new: Vec<(Who, Level)> = picked.into_iter().filter(|(w, l)| acl.level(*w) != *l || matches!(w, Who::Servers(..))).collect();
                let all = self.main.as_ref().is_some_and(|w| w.global::<People>().get_all_files());
                // (also without a change: files from before may not have these permissions yet)
                if changed || all {
                    self.do_deeds(vec![(on, Deed::Rights(path.clone(), new, all))], format!("The permissions of {} are changed.{}", path.trim_start_matches("/mnt/"), if all { SNAPSHOT } else { "" }));
                }
            }
            Click::Start(form, name) => self.start_form(form, &name),
            Click::Picked => {
                if let Some(w) = &self.main {
                    let g = w.global::<People>();
                    g.set_changed_picks(g.get_picks().iter().map(|p| p.on).ne(self.people.before.iter().copied()));
                    g.set_message(SharedString::new());
                    g.set_picked_names(g.get_picks().iter().filter(|p| p.on).map(|p| p.name.to_string()).collect::<Vec<_>>().join(", ").into());
                }
            }
            Click::Reset => self.reset_rights(),
            Click::Free(n) => {
                if accounts::gone(&self.people.all, self.given()).contains(&(n as i64)) {
                    self.settings.freed.push(n as i64);
                    self.save();
                }
                self.show_people();
            }
            Click::Save => self.save_account(false),
            Click::Renumber => self.save_account(true),
            Click::DropMember(name) => {
                if let Some(a) = accounts::people(&self.people.all).into_iter().find(|a| a.name == name && !a.admin) {
                    let all = a.on.into_keys().map(|on| (on, Deed::DropPerson(name.clone()))).collect();
                    self.do_deeds(all, format!("{name} is deleted."));
                }
            }
            Click::DropGroup(name) => {
                if let Some(a) = accounts::groups(&self.people.all).into_iter().find(|a| a.name == name && !a.admin) {
                    let all = a.on.into_keys().map(|on| (on, Deed::DropTeam(name.clone()))).collect();
                    self.do_deeds(all, format!("The group {name} is deleted."));
                }
            }
            Click::CloseNotice => {
                if let Some(w) = &self.main {
                    w.global::<People>().set_notice(SharedString::new());
                }
            }
        }
    }

    fn start_form(&mut self, form: i32, name: &str) {
        // (for a new one, to know which of the numbers that were set free nothing uses)
        if form == NUMBERS || form != RESET && !self.settings.freed.is_empty() {
            self.count_files();
        }
        let Some(w) = &self.main else { return };
        let g = w.global::<People>();
        let all = &self.people.all;
        let (people, groups) = (accounts::people(all), accounts::groups(all));
        let one = match form {
            3 => people.iter().find(|a| a.name == name),
            4 => groups.iter().find(|a| a.name == name),
            _ => None,
        };
        g.set_admin(one.is_some_and(|a| a.admin));
        g.set_name(one.map(|a| a.name.as_str()).unwrap_or_default().into());
        g.set_full_name(SharedString::new());
        g.set_password(SharedString::new());
        g.set_signs_in(one.map_or(true, |a| a.smb));
        g.set_message(SharedString::new());
        g.set_note(one.map(|a| note(all, a, form == 3)).unwrap_or_default().into());
        g.set_clash(one.is_some_and(|a| accounts::clash(all, a, form == 3).is_some()));
        g.set_lacking(one.is_some_and(|a| !a.admin && !a.missing.is_empty()));
        g.set_places(one.map(|a| a.on.keys().cloned().collect::<Vec<_>>().join(" and ")).unwrap_or_default().into());
        let row = |name: &str, details: &str, on| PickRow { key: name.into(), name: name.into(), details: details.into(), on };
        let on = |name: &str| one.is_some_and(|a| a.with.iter().any(|w| w == name));
        let picks: Vec<PickRow> = match form {
            2 | 4 => people.iter().filter(|p| !p.admin).map(|p| row(&p.name, "", on(&p.name))).collect(),
            RESET => all.iter().flat_map(|(a, r)| r.acls.keys().map(move |p| (a, r, p))).map(|(a, r, p)| PickRow { key: format!("{a}|{p}").into(), ..row(&accounts::dataset_name(all, a, p), &r.summary(p), false) }).collect(),
            _ => groups.iter().filter(|x| !one.is_some_and(|m| m.admin) || !x.admin).map(|x| row(&x.name, "", on(&x.name))).collect(),
        };
        self.people.before = picks.iter().map(|p| p.on).collect();
        g.set_picks(ModelRc::new(VecModel::from(picks)));
        g.set_changed_picks(false);
        self.people.open = Default::default();
        self.people.picked = if form == RESET { accounts::everyone(all).into_iter().map(|n| (None, n, Level::None)).collect() } else { vec![] };
        g.set_form(form);
        self.show_people();
    }

    fn reset_rights(&mut self) {
        let Some(w) = &self.main else { return };
        let all = &self.people.all;
        // (what is known can have changed since the page was opened, so each is looked up)
        let mut picked: Vec<(&String, &Rights, &String)> = vec![];
        for p in w.global::<People>().get_picks().iter().filter(|p| p.on) {
            let (on, path) = p.key.split_once('|').unwrap_or_default();
            let Some(d) = all.get_key_value(on).and_then(|(a, r)| Some((a, r, r.acls.get_key_value(path)?.0))) else {
                return w.global::<People>().set_message(format!("{} is not there any more, or its TrueNAS does not answer. Nothing was reset.", p.name).into());
            };
            picked.push(d);
        }
        let levels: Vec<(String, Level)> = self.people.picked.iter().map(|(_, n, l)| (n.clone(), *l)).collect();
        let said = match &picked[..] {
            [] => return,
            [(a, _, p)] => format!("The permissions of {} are reset.{SNAPSHOT}", accounts::dataset_name(all, a, p)),
            more => format!("The permissions of {} datasets are reset.{SNAPSHOT}", more.len()),
        };
        let lost: Vec<String> = picked.iter().filter(|(_, r, p)| r.unknown_servers(p)).map(|(a, _, p)| accounts::dataset_name(all, a, p)).collect();
        if !lost.is_empty() {
            // (a new list can only name whom the TrueNAS knows)
            return w.global::<People>().set_message(format!("Servers would lose {} by NFS, as the TrueNAS does not know their users. Open it on the Shares page first, and press Take Over or pick Automatic (servers) for Files Belong To.", lost.join(" and ")).into());
        }
        // (they would get nothing there, and nobody would be told)
        for (a, r, _) in &picked {
            let missing: Vec<&str> = levels.iter().filter(|(n, l)| *l != Level::None && !accounts::is_known(r, n)).map(|(n, _)| n.as_str()).collect();
            if !missing.is_empty() {
                return w.global::<People>().set_message(format!("{a} does not have {} yet. Open that on the page Users and Groups and press Save to make it there, too. Nothing was reset.", missing.join(" and ")).into());
            }
        }
        let mut each: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (a, _, p) in picked {
            each.entry(a.clone()).or_default().push(p.clone());
        }
        let deeds = each.into_iter().map(|(a, paths)| (a.clone(), Deed::Reset(paths, accounts::levels_on(&all[&a], &levels)))).collect();
        self.do_deeds(deeds, said);
    }

    /// `renumber`: with a number that is free on all servers.
    fn save_account(&mut self, renumber: bool) {
        let Some(w) = &self.main else { return };
        let g = w.global::<People>();
        let all = &self.people.all;
        let name = g.get_name().trim().to_string();
        let password = g.get_password().to_string();
        let form = g.get_form();
        let new = form == 1 || form == 2;
        let (people, groups) = (accounts::people(all), accounts::groups(all));
        let problem = if new { accounts::name_problem(all, &name) } else { None };
        let problem = problem.or((form == 1 && g.get_signs_in() && password.is_empty()).then_some("Type a password for signing in from Windows."));
        let problem = problem.or((renumber && form == 3 && g.get_signs_in() && password.is_empty()).then_some("Type a password first. A new number needs one, and it can be the same as before."));
        g.set_message(problem.unwrap_or_default().into());
        if problem.is_some() {
            return;
        }
        let unused = self.unused();
        let number = accounts::next_number(all, accounts::Given { freed: &unused, ..self.given() }, form == 1 || form == 3);
        let now = if form == 3 { &people } else { &groups }.iter().find(|a| a.name == name && !new);
        if !new && now.is_none() {
            return;
        }
        let smb = now.map_or(g.get_signs_in(), |a| a.smb);
        let picks = |on: bool| g.get_picks().iter().filter(|p| p.on == on).map(|p| p.name.to_string()).collect::<Vec<_>>();
        // (a number that is not the same everywhere stays as it is on each)
        let number_on = |a: Option<&Account>, on: &str| a.and_then(|a| a.on.get(on).copied().or(a.on.values().next().copied())).unwrap_or(number);
        let mut left_out = vec![];
        let mut deeds = vec![];
        for on in all.keys() {
            let missing = now.is_some_and(|a| !a.on.contains_key(on));
            if missing && now.is_some_and(|a| a.admin) {
                continue;
            }
            let d = if form == 1 || form == 3 {
                if missing && smb && password.is_empty() {
                    left_out.push(on.clone());
                    continue;
                }
                let full_name = if new { g.get_full_name().trim().to_string() } else { now.map(|a| a.full_name.clone()).unwrap_or_default() };
                let join = picks(true).into_iter().map(|n| Join { gid: number_on(groups.iter().find(|x| x.name == n), on), name: n }).collect();
                Deed::Person { name: name.clone(), full_name, uid: if renumber { number } else { number_on(now, on) }, smb, password: password.clone(), join, leave: picks(false) }
            } else {
                Deed::Team { group: Join { name: name.clone(), gid: if renumber { number } else { number_on(now, on) } }, join: picks(true), leave: picks(false) }
            };
            let d = if renumber { Deed::Renumber(Box::new(d)) } else { d };
            deeds.push((on.clone(), d));
        }
        let mut said = match form {
            1 => format!("{name} is added."),
            2 => format!("The group {name} is added."),
            _ if renumber => format!("{name} has the number {number} on all TrueNAS servers now."),
            _ => format!("{name} is changed."),
        };
        if !left_out.is_empty() {
            said += &format!(" It is still missing on {}. Save it with the password to make it there too.", left_out.join(" and "));
        }
        if new || renumber {
            // (not given again when this one is deleted, until the user says so: files keep the number)
            let last = if form == 1 || form == 3 { &mut self.settings.last_number } else { &mut self.settings.last_group };
            *last = number.max(*last);
            self.settings.freed.retain(|n| *n != number);
            self.save();
        }
        self.do_deeds(deeds, said);
    }
}

/// What the page of a person or a group says about the servers.
fn note(all: &All, a: &Account, person: bool) -> String {
    if let Some(why) = accounts::clash(all, a, person) {
        return format!("{why}. Press Give a New Number below to make it the same everywhere.");
    }
    let Some(what) = a.differs() else { return String::new() };
    let how = match (a.missing.is_empty(), a.smb) {
        (false, true) => "Type the password and press Save to make this person there too. It becomes the password on all of them.",
        (false, false) => "Press Save to make it there too.",
        _ => "Press Save to make it the same as shown here.",
    };
    format!("{what}. {how}")
}

/// What it does to the made-up servers of the demo.
fn made_up(r: &mut Rights, d: &Deed) {
    let mut id = r.members.iter().map(|m| m.id).chain(r.groups.iter().map(|g| g.id)).max().unwrap_or(0);
    let mut group = |r: &mut Rights, g: &Join| match r.groups.iter().find(|x| x.name == g.name) {
        Some(x) => x.id,
        None => {
            id += 1;
            r.groups.push(crawlspace::core::rights::Group { id, gid: g.gid, name: g.name.clone(), admin: false });
            r.numbers.push(g.gid);
            id
        }
    };
    match d {
        Deed::Rights(path, new, _) => {
            if let Some(a) = r.acls.get_mut(path) {
                a.acl = Some(a.with(new));
            }
        }
        Deed::Person { name, full_name, uid, smb, join, leave, .. } => {
            let join: Vec<i64> = join.iter().map(|g| group(r, g)).collect();
            let leave: Vec<i64> = r.groups.iter().filter(|g| leave.contains(&g.name)).map(|g| g.id).collect();
            if !r.members.iter().any(|m| m.name == *name) {
                r.members.push(Member { id: *uid, uid: *uid, name: name.clone(), full_name: full_name.clone(), smb: *smb, ..Default::default() });
                r.numbers.push(*uid);
            }
            for m in r.members.iter_mut().filter(|m| m.name == *name) {
                m.groups.retain(|g| !leave.contains(g) && !join.contains(g));
                m.groups.extend(&join);
            }
        }
        Deed::Renumber(d) => {
            match &**d {
                Deed::Person { name, uid, .. } => r.members.iter_mut().filter(|m| m.name == *name).for_each(|m| m.uid = *uid),
                Deed::Team { group, .. } => r.groups.iter_mut().filter(|g| g.name == group.name).for_each(|g| g.gid = group.gid),
                _ => {}
            }
            made_up(r, d);
        }
        Deed::DropPerson(name) => r.members.retain(|m| m.name != *name),
        Deed::Team { group: g, join, leave } => {
            let id = group(r, g);
            for m in &mut r.members {
                if leave.contains(&m.name) {
                    m.groups.retain(|g| *g != id);
                } else if join.contains(&m.name) && !m.groups.contains(&id) {
                    m.groups.push(id);
                }
            }
        }
        Deed::DropTeam(name) => r.groups.retain(|g| g.name != *name),
        Deed::Reset(paths, new) => {
            for (path, a) in r.acls.iter_mut().filter(|(p, _)| paths.contains(p)) {
                let mut all = new.clone();
                all.extend(r.servers.iter().filter(|s| s.path == *path).filter_map(|s| Some((s.who()?, s.need()))));
                a.acl = Some(a.fresh(&all));
            }
        }
    }
}
