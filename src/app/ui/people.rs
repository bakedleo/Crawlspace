//! The page of the people and groups, the same on all TrueNAS servers, and what each can open.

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
    pub all: All,
    /// Why the others don't.
    pub problems: BTreeMap<String, String>,
    reading: Vec<String>,
    work: Option<Work>,
    /// The datasets with folders that are closed to servers, by TrueNAS.
    pub closed: BTreeMap<String, Vec<String>>,
    /// The groups of the open person, or the people in the open group, and which it was before.
    with: Vec<String>,
    with_before: Vec<String>,
    /// What it may open, by TrueNAS and path, where that is not as before.
    opens: BTreeMap<(String, String), Level>,
    /// Whose files there are on each TrueNAS, for the numbers of deleted ones, and why not.
    files: BTreeMap<String, Result<Vec<accounts::Files>, String>>,
}

/// Something that is being done on one or more servers.
struct Work {
    waiting: Vec<String>,
    good: usize,
    bad: Vec<String>,
    said: String,
    /// The datasets that are reset, by TrueNAS and path. Then the Shares page says how it went.
    resets: Vec<(String, String)>,
}

/// The form with the numbers of deleted people and groups.
const NUMBERS: i32 = 6;

impl State {
    /// Another TrueNAS may get this name.
    pub fn forget(&mut self, address: &str) {
        self.all.remove(address);
        self.problems.remove(address);
        self.files.remove(address);
        self.closed.remove(address);
        self.reading.retain(|a| a != address);
    }

    /// It does not answer, so what was known of it may be old.
    pub fn lost(&mut self, address: &str, why: String) {
        if self.work.is_none() {
            self.all.remove(address);
            self.problems.insert(address.into(), why);
        }
    }

    pub fn is_reading(&self, address: &str) -> bool {
        self.reading.iter().any(|a| a == address)
    }

    pub fn is_resetting(&self, address: &str, path: &str) -> bool {
        self.work.as_ref().is_some_and(|w| w.resets.iter().any(|r| r.0 == address && r.1 == path))
    }

    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }
}

pub enum Done {
    Read(String, Result<Box<Rights>, String>),
    Files(String, Result<Vec<accounts::Files>, String>),
    /// The datasets with folders that are closed to servers.
    Closed(String, Vec<String>),
    /// What was done on this server or why not, and what there is now.
    Did(String, Result<(), String>, Option<Box<Rights>>),
}

pub enum Click {
    /// The form, and the name of whom it is about.
    Start(i32, String),
    /// The dataset as "address|path", and what may be done there.
    Level(String, i32),
    /// Takes one out of the group.
    Leave(String),
    /// Some are added to `with` (1), or datasets (2).
    StartAdd(i32),
    PickAdd(i32, bool),
    Add,
    Save,
    Renumber,
    DropMember(String),
    DropGroup(String),
    /// Lets a number be given again.
    Free(i32),
    CloseNotice,
    Check,
}

pub fn wire(w: &MainWindow) {
    let g = w.global::<People>();
    let send = |c| click(super::Click::People(c));
    g.on_level(move |key, l| send(Click::Level(key.into(), l)));
    g.on_leave(move |name| send(Click::Leave(name.into())));
    g.on_start_add(move |what| send(Click::StartAdd(what)));
    g.on_pick_add(move |i, on| send(Click::PickAdd(i, on)));
    g.on_add(move || send(Click::Add));
    g.on_start(move |f, name| send(Click::Start(f, name.into())));
    g.on_save(move || send(Click::Save));
    g.on_renumber(move || send(Click::Renumber));
    g.on_free(move |n| send(Click::Free(n)));
    g.on_drop_member(move |name| send(Click::DropMember(name.into())));
    g.on_drop_group(move |name| send(Click::DropGroup(name.into())));
    g.on_close_notice(move || send(Click::CloseNotice));
    g.on_check(move || send(Click::Check));
}

impl App {
    /// The paths of the datasets on a TrueNAS.
    fn paths(&self, address: &str) -> Vec<String> {
        self.nas.list.get(address).and_then(|o| o.reading.as_ref()).map(|r| r.datasets.iter().filter(|d| !d.path.is_empty() && !d.locked && !d.read_only).map(|d| d.path.clone()).collect()).unwrap_or_default()
    }

    /// Reads the TrueNAS servers, and then who has access there.
    pub fn open_people(&mut self) {
        let there: Vec<String> = self.nas.list.keys().cloned().collect();
        self.people.all.retain(|a, _| there.contains(a));
        self.people.problems.retain(|a, _| there.contains(a));
        if self.demo {
            if self.people.all.is_empty() {
                self.people.all = accounts::demo();
                self.people.all.retain(|a, _| there.contains(a));
                self.people.closed = [("truenas.home.arpa".to_string(), vec!["/mnt/tank/archive".to_string()])].into();
            }
        }
        // (the rights follow when each has answered)
        self.read_nas();
        self.show_people();
    }

    /// Who has access on one TrueNAS.
    pub fn read_rights(&mut self, on: &str) {
        if self.demo || self.people.work.is_some() || self.people.is_reading(on) {
            return;
        }
        let paths = self.paths(on);
        let Some(client) = self.nas.list.get(on).map(|o| o.client.clone()) else { return };
        self.people.reading.push(on.into());
        let on = on.to_string();
        self.rt.spawn(async move {
            let r = client.rights(&paths).await.map(Box::new);
            let known = r.as_ref().ok().cloned();
            push(Cmd::People(Done::Read(on.clone(), r)));
            // (this looks into folders, so it comes later)
            if let Some(r) = known {
                match client.closed(&r).await {
                    Ok(all) => push(Cmd::People(Done::Closed(on, all))),
                    Err(why) => log::warn!("TrueNAS: folders that are closed to servers: {why}"),
                }
            }
        });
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
        view::people(&g, &p.all, &mut self.orders.borrow_mut().people);
        let gone = accounts::gone(&p.all, self.given());
        g.set_gone(gone.len() as i32);
        if g.get_form() == NUMBERS {
            view::numbers(&g, &p.all, &p.files, &gone);
        }
        if matches!(g.get_form(), 1..=4) {
            self.show_account(&g);
        }
    }

    /// The open person or group, as it is on the servers.
    fn account(&self, g: &People<'_>) -> Option<Account> {
        let name = g.get_name();
        match g.get_form() {
            3 => accounts::people(&self.people.all),
            4 => accounts::groups(&self.people.all),
            _ => vec![],
        }.into_iter().find(|a| name == a.name.as_str())
    }

    /// Its groups or people, and what it can open.
    fn show_account(&self, g: &People<'_>) {
        let p = &self.people;
        let person = matches!(g.get_form(), 1 | 3);
        let members = view::members(&p.all);
        let row = |name: &String| PickRow { key: name.as_str().into(), head: Default::default(), name: name.as_str().into(), details: if person { members(name) } else { String::new() }.into(), kind: person as i32, on: true };
        if let Some(all) = view::renew(&g.get_with(), p.with.iter().map(row).collect(), |a, b| a.key == b.key, |_, r| r) {
            g.set_with(all);
        }
        let rows = self.account(g).map(|a| view::opens(&p.all, &a, person, if person { &p.with } else { &[] }, &p.opens).0).unwrap_or_default();
        if let Some(all) = view::renew(&g.get_opens(), rows, |a, b| a.key == b.key && a.by.is_empty() == b.by.is_empty(), |_, r| r) {
            g.set_opens(all);
        }
        g.set_opening(!p.opens.is_empty());
        g.set_touched(p.with != p.with_before || !p.opens.is_empty());
    }

    /// Those that can be added on the open page.
    fn start_adding(&self, what: i32) {
        let Some(w) = &self.main else { return };
        let g = w.global::<People>();
        let p = &self.people;
        let form = g.get_form();
        let person = matches!(form, 1 | 3);
        let one = self.account(&g);
        let rows: Vec<PickRow> = if what == 2 {
            one.map(|a| view::opens(&p.all, &a, person, if person { &p.with } else { &[] }, &p.opens).1).unwrap_or_default()
        } else {
            let members = view::members(&p.all);
            let all = if person { accounts::groups(&p.all) } else { accounts::people(&p.all) };
            // (admins and their groups are changed in TrueNAS)
            all.iter().filter(|x| !p.with.contains(&x.name) && (if person { !one.as_ref().is_some_and(|m| m.admin) || !x.admin } else { !x.admin })).map(|x| PickRow { key: x.name.as_str().into(), head: Default::default(), name: x.name.as_str().into(), details: members(&x.name).into(), kind: person as i32, on: false }).collect()
        };
        g.set_adds(ModelRc::new(VecModel::from(rows)));
        g.set_adds_count(0);
        g.set_add_level(0);
        g.set_inside(what);
    }

    fn add_picked(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<People>();
        let keys: Vec<String> = g.get_adds().iter().filter(|a| a.on).map(|a| a.key.into()).collect();
        if g.get_inside() == 2 {
            let level = Level::from_index(g.get_add_level() + 1);
            for key in keys {
                if let Some((on, path)) = key.split_once('|') {
                    self.people.opens.insert((on.into(), path.into()), level);
                }
            }
        } else {
            self.people.with.extend(keys);
            self.people.with.sort();
        }
        g.set_adds_count(0);
        g.set_inside(0);
        g.set_message(SharedString::new());
        self.show_people();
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

    /// Does something on each of these servers, at the same time.
    pub(super) fn do_deeds(&mut self, all: Vec<(String, Deed)>, said: String, resets: Vec<(String, String)>) {
        if self.people.work.is_some() || all.is_empty() {
            return;
        }
        self.people.work = Some(Work { waiting: all.iter().map(|(on, _)| on.clone()).collect(), good: 0, bad: vec![], said, resets });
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
            Done::Closed(on, all) => {
                self.people.closed.insert(on, all);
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
                    if work.resets.is_empty() {
                        self.worked(work);
                    } else {
                        self.was_reset(work);
                    }
                }
            }
        }
        self.renew_edit();
        self.show_nas();
        self.show_people();
    }

    fn was_reset(&mut self, work: Work) {
        for (on, path) in &work.resets {
            // (what was closed is open now)
            if let Some(all) = self.people.closed.get_mut(on).filter(|_| work.bad.is_empty()) {
                all.retain(|p| p != path);
            }
        }
        for (on, path) in &work.resets {
            let name = path.rsplit('/').next().unwrap_or_default();
            let bad: Vec<&str> = work.bad.iter().filter(|b| work.resets.len() == 1 || b.contains(name)).map(String::as_str).collect();
            self.record(crawlspace::core::history::About::Access, format!("Reset the Permissions of {name} on {}", super::watch::short(on)), bad.join(" "), !bad.is_empty());
        }
        if work.bad.is_empty() {
            self.say_nas(&work.said, false);
        } else {
            let more = if work.good > 0 || work.resets.len() > 1 { "\nAll others are reset." } else { "" };
            self.say_nas(&format!("Not reset:\n{}{more}", work.bad.join("\n")), true);
        }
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
        if work.good == 0 && g.get_form() != 0 {
            return g.set_message(bad.into());
        }
        g.set_password(SharedString::new());
        g.set_form(0);
        g.set_inside(0);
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
            Click::Level(key, l) => {
                let Some((on, path)) = key.split_once('|').map(|(a, p)| (a.to_string(), p.to_string())) else { return };
                let Some(w) = &self.main else { return };
                let g = w.global::<People>();
                let person = g.get_form() == 3;
                let now = self.account(&g).and_then(|a| {
                    let n = *a.on.get(&on)?;
                    Some(self.people.all.get(&on)?.acls.get(&path)?.level(if person { Who::Person(n) } else { Who::Group(n) }))
                });
                let level = Level::from_index(l);
                if level == now.unwrap_or(Level::None) {
                    self.people.opens.remove(&(on, path));
                } else {
                    self.people.opens.insert((on, path), level);
                }
                g.set_message(SharedString::new());
                self.show_people();
            }
            Click::Leave(name) => {
                self.people.with.retain(|n| *n != name);
                self.show_people();
            }
            Click::StartAdd(what) => self.start_adding(what),
            Click::PickAdd(i, on) => {
                if let Some(w) = &self.main {
                    let g = w.global::<People>();
                    g.set_adds_count(view::pick(&g.get_adds(), i, on));
                }
            }
            Click::Add => self.add_picked(),
            Click::Start(form, name) => self.start_form(form, &name),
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
                    self.do_deeds(all, format!("{name} is deleted."), vec![]);
                }
            }
            Click::DropGroup(name) => {
                if let Some(a) = accounts::groups(&self.people.all).into_iter().find(|a| a.name == name && !a.admin) {
                    let all = a.on.into_keys().map(|on| (on, Deed::DropTeam(name.clone()))).collect();
                    self.do_deeds(all, format!("The group {name} is deleted."), vec![]);
                }
            }
            Click::Check => self.open_people(),
            Click::CloseNotice => {
                if let Some(w) = &self.main {
                    w.global::<People>().set_notice(SharedString::new());
                }
            }
        }
    }

    fn start_form(&mut self, form: i32, name: &str) {
        // (for a new one, to know which of the numbers that were set free nothing uses)
        if form == NUMBERS || !self.settings.freed.is_empty() {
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
        self.people.with = one.map(|a| a.with.clone()).unwrap_or_default();
        self.people.with_before = self.people.with.clone();
        self.people.opens.clear();
        // (the lists of the one before)
        g.set_with(ModelRc::default());
        g.set_opens(ModelRc::default());
        g.set_inside(0);
        g.set_form(form);
        self.show_people();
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
        let with = &self.people.with;
        // (whoever is not in the list leaves, also where only one server had it)
        let others: Vec<String> = if form == 1 || form == 3 { &groups } else { &people }.iter().filter(|x| !with.contains(&x.name) && (form == 1 || form == 3 || !x.admin)).map(|x| x.name.clone()).collect();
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
                let join = with.iter().cloned().map(|n| Join { gid: number_on(groups.iter().find(|x| x.name == n), on), name: n }).collect();
                Deed::Person { name: name.clone(), full_name, uid: if renumber { number } else { number_on(now, on) }, smb, password: password.clone(), join, leave: others.clone() }
            } else {
                Deed::Team { group: Join { name: name.clone(), gid: if renumber { number } else { number_on(now, on) } }, join: with.clone(), leave: others.clone() }
            };
            let who = if renumber { number } else { number_on(now, on) };
            let who = if form == 1 || form == 3 { Who::Person(who) } else { Who::Group(who) };
            let d = if renumber { Deed::Renumber(Box::new(d)) } else { d };
            let opens: Vec<Deed> = self.people.opens.iter().filter(|((a, _), _)| a == on).map(|((_, path), l)| Deed::Rights(path.clone(), vec![(who, *l)])).collect();
            deeds.push((on.clone(), if opens.is_empty() { d } else { Deed::Several(std::iter::once(d).chain(opens).collect()) }));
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
        self.do_deeds(deeds, said, vec![]);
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
pub(super) fn made_up(r: &mut Rights, d: &Deed) {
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
        Deed::Several(all) => all.iter().for_each(|d| made_up(r, d)),
        Deed::Rights(path, new) => {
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
