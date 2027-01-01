//! The copies of datasets on another TrueNAS, on the Shares page.

use super::nas::{host_of, Done, What};
use super::*;
use crate::{Copies, Shares};
use crawlspace::core::copies::{self as copy, Copy, Place, Task, Went};
use crawlspace::core::nas::Reading;
use crawlspace::net::copies as work;
use crawlspace::net::nas::Nas;

pub enum Click {
    /// The datasets of a TrueNAS: the copy of a single one, or the page that starts them.
    BackUp(String, Vec<String>),
    Open(String),
    Picked,
    Start,
    Now,
    /// The one with this key, from the page Backups.
    NowOf(String),
    /// The one that is open, while it runs.
    Halt,
    Save,
    Share(bool),
    /// On or off for a while.
    Turn(bool),
    Stop,
    /// The opened one is not renewed any more: the page that lets it go on.
    Again,
    Use,
    Close,
}

pub fn wire(w: &MainWindow) {
    let send = |c| click(super::Click::Nas(nas::Click::Copy(c)));
    let g = w.global::<Copies>();
    g.on_open(move |key| send(Click::Open(key.into())));
    g.on_picked(move || send(Click::Picked));
    g.on_start(move || send(Click::Start));
    g.on_now(move || send(Click::Now));
    g.on_halt(move || send(Click::Halt));
    g.on_save(move || send(Click::Save));
    g.on_turn(move |on| send(Click::Turn(on)));
    g.on_share(move |on| send(Click::Share(on)));
    g.on_again(move || send(Click::Again));
    g.on_stop(move || send(Click::Stop));
    g.on_use(move || send(Click::Use));
    g.on_close(move || send(Click::Close));
}

fn hour_and_days(g: &Copies<'_>) -> (u32, u32) {
    (g.get_hour().clamp(0, 23) as u32, copy::DAYS[(g.get_keep().max(0) as usize).min(copy::DAYS.len() - 1)])
}

/// Which of the choices is nearest.
fn keep(days: u32) -> i32 {
    (0..copy::DAYS.len()).min_by_key(|i| copy::DAYS[*i].abs_diff(days)).unwrap_or(2) as i32
}

fn names_of(ids: &[String]) -> Vec<String> {
    ids.iter().map(|id| id.rsplit('/').next().unwrap_or_default().to_string()).collect()
}

impl App {
    /// The copy that is renewed from a dataset, and the TrueNAS with it.
    pub(super) fn copy_of(&self, address: &str, id: &str) -> Option<(&String, &Copy)> {
        let is = |t: &Task| t.source == id && t.host.eq_ignore_ascii_case(host_of(address));
        self.nas.readings().find_map(|(on, r)| Some((on, r.copies.iter().find(|c| c.task.as_ref().is_some_and(is))?)))
    }

    /// What the page of a dataset says about backups: the button, and a line.
    pub fn backup_of(&self, address: &str, id: &str) -> (&'static str, String) {
        match self.copy_of(address, id) {
            Some((on, c)) => {
                let (_, state, details) = c.about(chrono::Local::now());
                ("Open", format!("To {on}. {state}. {}", details.split_once(". ").map_or("", |(_, r)| r)).trim().into())
            }
            None if self.nas.list.len() > 1 => ("Back Up", "A copy each night that nobody can change, with older versions".into()),
            None => ("", "Connect a second TrueNAS for this".into()),
        }
    }

    fn places(&self, address: &str) -> Vec<Place> {
        let of = match self.nas.backing.as_slice() {
            [id] => Some((host_of(address), id.as_str())),
            _ => None,
        };
        copy::places(self.nas.readings(), address, of)
    }

    /// Snapshots on the first TrueNAS that its backups do not need any more, and that it keeps.
    pub(super) fn tidy_copies(&self) {
        // (one that does not answer could have a copy that needs them)
        if self.demo || self.nas.list.values().any(|o| o.reading.is_none()) {
            return;
        }
        for (address, one) in &self.nas.list {
            for d in one.reading.iter().flat_map(|r| &r.datasets) {
                let is = |c: &Copy| c.is_left_from(host_of(address), &d.id) || c.task.as_ref().is_some_and(|t| t.source == d.id && t.host.eq_ignore_ascii_case(host_of(address)));
                let found: Vec<(&nas::One, &Copy)> = self.nas.list.values().flat_map(|o| o.reading.iter().flat_map(move |r| r.copies.iter().map(move |c| (o, c)))).filter(|(_, c)| is(c)).collect();
                // (an ended one has no days of its own)
                let Some(days) = found.iter().filter_map(|(_, c)| c.task.as_ref().map(|t| t.days)).max() else { continue };
                if found.iter().any(|(_, c)| c.empty || c.task.as_ref().is_some_and(|t| t.went == Went::Running)) {
                    continue;
                }
                let all: Vec<(Arc<Nas>, String)> = found.iter().map(|(o, c)| (o.client.clone(), c.id.clone())).collect();
                let (client, source, address) = (one.client.clone(), d.id.clone(), address.clone());
                self.rt.spawn(async move {
                    match work::tidy(&client, &source, &all, days).await {
                        Ok(n) => sheets::done(sheets::Done::Tidied(address, n, true)),
                        Err(why) => log::warn!("{address}: old snapshots of a backup: {why}"),
                    }
                });
            }
        }
    }

    /// The TrueNAS and the dataset that a copy was made from, if it is not renewed any more.
    fn left_from(&self, on: &str, c: &Copy) -> Option<(String, String)> {
        self.nas.readings().filter(|(a, _)| *a != on).find_map(|(a, r)| Some((a.clone(), r.datasets.iter().find(|d| c.is_left_from(host_of(a), &d.id))?.id.clone()))).filter(|(a, id)| self.copy_of(a, id).is_none())
    }

    /// The TrueNAS and the copy that are open.
    fn opened(&self) -> Option<(String, Copy)> {
        self.copy_at(&self.main.as_ref()?.global::<Copies>().get_opened())
    }

    pub(super) fn copy_at(&self, key: &str) -> Option<(String, Copy)> {
        let (on, id) = key.split_once('/')?;
        let c = self.nas.list.get(on)?.reading.as_ref()?.copies.iter().find(|c| c.id == id)?;
        Some((on.into(), c.clone()))
    }

    /// The connected TrueNAS that a copy comes from.
    fn origin(&self, t: &Task) -> Option<(&String, &nas::One)> {
        self.nas.list.iter().find(|(a, _)| host_of(a).eq_ignore_ascii_case(&t.host))
    }

    /// Another TrueNAS copies the same dataset, too.
    fn is_shared(&self, on: &str, c: &Copy) -> bool {
        let Some(t) = &c.task else { return false };
        self.nas.readings().flat_map(|(a, r)| r.copies.iter().map(move |o| (a, o))).any(|(a, o)| (a != on || o.id != c.id) && o.task.as_ref().is_some_and(|o| o.source == t.source && o.host == t.host))
    }

    /// Both are virtual machines of the same Proxmox host.
    fn together(&self, a: &str, b: &str) -> Option<String> {
        let host = |n: &str| {
            let mut all = machines::shown(&self.hosts).flat_map(|h| h.reading.machines.iter().map(move |m| (&h.id, m))).filter(|(_, m)| m.is_nas() && m.address().is_some_and(|x| x.eq_ignore_ascii_case(host_of(n)))).map(|(h, m)| (h.clone(), m.node.clone()));
            all.next()
        };
        let (a, b) = (host(a)?, host(b)?);
        (a == b).then_some(a.1)
    }

    /// The open page, with what is known now. What the user picked stays.
    pub fn show_copy(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Copies>();
        g.set_busy(self.nas.is_busy());
        let of = g.get_of();
        if let Some((on, id)) = of.split_once('/') {
            let places = self.places(on);
            let Some(r) = self.nas.list.get(on).and_then(|o| o.reading.as_ref()).filter(|r| r.datasets.iter().any(|d| d.id == id)) else { return };
            let used = r.datasets.iter().filter(|d| self.nas.backing.contains(&d.id)).map(|d| d.used).sum();
            let Some(p) = places.get(g.get_place().max(0) as usize) else {
                return g.set_message("No other TrueNAS answers now. The Connections page says why.".into());
            };
            // (a message about what failed stays until something else is picked)
            g.set_goes_on(p.into.is_some());
            if let Some(why) = copy::no_room(u64::saturating_sub(used, p.into.as_ref().map_or(0, |i| i.1)), p.free) {
                g.set_message(why.into());
            }
            let same = self.together(on, &p.nas).map(|h| format!("Both TrueNAS servers are virtual machines on {h}. This copy helps when a file or a pool is lost, but not when that host is."));
            g.set_warning(same.unwrap_or_default().into());
        }
        if g.get_opened().is_empty() {
            return;
        }
        let Some((on, c)) = self.opened() else {
            // (it became a dataset, or it is gone)
            if self.nas.list.values().all(|o| o.reading.is_some() || !o.is_reading()) {
                g.set_opened(SharedString::new());
            }
            return;
        };
        g.set_row(view::copy_row(&on, &c));
        g.set_renewed(c.task.is_some());
        g.set_there(!c.path.is_empty() && !c.empty);
        g.set_empty(c.empty);
        g.set_can_again(self.left_from(&on, &c).is_some());
        if let Some(t) = &c.task {
            g.set_host(t.host.as_str().into());
            g.set_running(t.went == Went::Running);
            g.set_off(t.off);
            g.set_part(t.moved.percent.map_or(-1.0, |p| p as f32 / 100.0));
            g.set_stopping(self.is_stopping(&on, &c.id));
            let (hour, days) = hour_and_days(&g);
            g.set_changed_times(hour != t.hour || keep(days) != keep(t.days));
        } else {
            g.set_running(false);
            g.set_changed_times(false);
        }
        g.set_alive(c.task.as_ref().and_then(|t| self.origin(t)).is_some_and(|(_, o)| o.answers()));
        let share = self.nas.list.get(&on).and_then(|o| o.reading.as_ref()).and_then(|r| r.smb.iter().find(|s| s.enabled && !c.path.is_empty() && s.path.trim_end_matches('/') == c.path));
        g.set_shared(share.is_some());
        g.set_share_path(share.map(|s| format!(r"\\{}\{}", host_of(&on), s.name)).unwrap_or_default().into());
    }

    fn open_copy(&mut self, key: String) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Copies>();
        g.set_message(SharedString::new());
        g.set_of(SharedString::new());
        g.set_opened(key.into());
        if let Some(t) = self.opened().and_then(|(_, c)| c.task) {
            g.set_hour(t.hour as i32);
            g.set_keep(keep(t.days));
        }
        let name = self.opened().map(|(on, c)| {
            let hosts: Vec<String> = self.nas.list.keys().map(|a| super::watch::short(a).to_string()).collect();
            copy::own_name(&c, &self.taken(&on), &hosts)
        });
        g.set_new_name(name.unwrap_or_default().into());
        g.set_parents(view::strings(self.opened().map(|(on, c)| self.parents(&on, &c)).unwrap_or_default().into_iter()));
        g.set_parent(0);
        self.show_copy();
    }

    /// Where the opened copy can go: a dataset stays in its pool.
    fn parents(&self, on: &str, c: &Copy) -> Vec<String> {
        let pool = c.id.split('/').next().unwrap_or_default();
        let r = self.nas.list.get(on).and_then(|o| o.reading.as_ref());
        let inside = r.into_iter().flat_map(|r| r.datasets.iter()).filter(|d| !d.locked && d.is_ours() && d.id.starts_with(&format!("{pool}/")) && d.id.split('/').nth(1) != Some(copy::FOLDER));
        std::iter::once(pool.to_string()).chain(inside.map(|d| d.id.clone())).collect()
    }

    /// The dataset that the opened copy becomes.
    fn becomes(&self) -> Option<String> {
        use slint::Model;
        let g = self.main.as_ref()?.global::<Copies>();
        Some(format!("{}/{}", g.get_parents().row_data(g.get_parent().max(0) as usize)?, g.get_new_name().trim()))
    }

    /// All datasets that are known there, the copies too.
    fn taken(&self, on: &str) -> Vec<String> {
        self.nas.list.get(on).and_then(|o| o.reading.as_ref()).map(|r| r.datasets.iter().map(|d| d.id.clone()).chain(r.copies.iter().map(|c| c.id.clone())).collect()).unwrap_or_default()
    }

    pub fn on_copy_click(&mut self, c: Click) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Copies>();
        let (hour, days) = hour_and_days(&g);
        match c {
            Click::Open(key) => self.open_copy(key),
            Click::BackUp(nas, ids) => {
                let Some(first) = ids.first().cloned() else { return };
                if let Some(key) = self.copy_of(&nas, &first).filter(|_| ids.len() == 1).map(|(on, c)| format!("{on}/{}", c.id)) {
                    return self.open_copy(key);
                }
                self.nas.backing = ids.clone();
                let names = self.places(&nas).into_iter().map(|p| match p.into {
                    Some((id, used)) => format!("{}: {id}, {} there", p.nas, machines::size(used)),
                    None => format!("{}: {}, {} free", p.nas, p.pool, machines::size(p.free)),
                });
                g.set_places(view::strings(names));
                g.set_place(0);
                g.set_hour(2);
                g.set_keep(2);
                g.set_message(SharedString::new());
                g.set_warning(SharedString::new());
                g.set_of_name(crawlspace::core::accounts::listed(&names_of(&ids)).into());
                g.set_of_on(host_of(&nas).into());
                g.set_of(format!("{nas}/{first}").into());
                g.set_several(ids.len() > 1);
                self.show_copy();
            }
            Click::Again => {
                let Some((on, c)) = self.opened() else { return };
                let Some((nas, id)) = self.left_from(&on, &c) else { return };
                g.set_opened(SharedString::new());
                self.on_copy_click(Click::BackUp(nas.clone(), vec![id]));
                let at = self.places(&nas).iter().position(|p| p.nas == on && p.into.as_ref().is_some_and(|i| i.0 == c.id));
                if let Some(w) = &self.main {
                    w.global::<Copies>().set_place(at.unwrap_or(0) as i32);
                }
                self.show_copy();
            }
            Click::Picked => {
                g.set_message(SharedString::new());
                self.show_copy();
            }
            Click::Close => {
                g.set_of(SharedString::new());
                g.set_opened(SharedString::new());
                g.set_message(SharedString::new());
            }
            Click::Start => {
                let of = g.get_of();
                let Some((on, _)) = of.split_once('/') else { return };
                let Some(p) = self.places(on).into_iter().nth(g.get_place().max(0) as usize) else { return };
                let ids = self.nas.backing.clone();
                let names = crawlspace::core::accounts::listed(&names_of(&ids));
                let text = format!("{names} {} being copied to {} now, and each night at {hour:02}:00 from now on. {}", if ids.len() == 1 { "is" } else { "are" }, p.nas, if p.into.is_some() { "It goes on with what is there." } else { "The first time takes a while." });
                let (pool, into) = (p.pool, p.into.map(|i| i.0));
                // (of several, each that has a copy there goes on with it)
                let left = |id: &String| self.nas.list.get(&p.nas).and_then(|o| o.reading.as_ref()).and_then(|r| r.copies.iter().find(|c| c.id.split('/').next() == Some(pool.as_str()) && c.is_left_from(host_of(on), id))).map(|c| c.id.clone());
                let into: Vec<Option<String>> = if ids.len() == 1 { vec![into] } else { ids.iter().map(left).collect() };
                self.two(Some(on.to_string()), p.nas, text, true, move |a, b| Box::pin(async move {
                    let a = a.as_ref().ok_or("The TrueNAS is not connected.")?;
                    let mut done: Vec<String> = vec![];
                    for ((id, name), into) in ids.iter().zip(names_of(&ids)).zip(into) {
                        let o = work::Order { source: id.clone(), pool: pool.clone(), days, hour, into };
                        if let Err(why) = work::start(a, &b, &o).await {
                            return Err(if ids.len() == 1 { why } else if done.is_empty() { format!("{name}: {why} The others were not started.") } else { format!("{name}: {why} Started before that: {}.", crawlspace::core::accounts::listed(&done)) });
                        }
                        done.push(name);
                    }
                    Ok(String::new())
                }));
            }
            Click::Halt => {
                if let Some((on, c)) = self.opened() {
                    self.stop_copy(on, c);
                }
            }
            Click::NowOf(_) if self.nas.is_busy() => self.say_sheet("Something else is done on the TrueNAS servers now. Try again in a moment.", true),
            Click::NowOf(key) => {
                if let Some((on, copy)) = self.copy_at(&key) {
                    self.copy_now(on, copy);
                }
            }
            Click::Now => {
                if let Some((on, copy)) = self.opened() {
                    self.copy_now(on, copy);
                }
            }
            Click::Turn(on) if self.demo => {
                if let Some((nas, c)) = self.opened() {
                    self.demo_turn(&nas, &c.id, on);
                }
            }
            Click::Save | Click::Share(_) | Click::Turn(_) | Click::Stop | Click::Use => {
                let Some((on, copy)) = self.opened() else { return };
                let from = copy.task.as_ref().and_then(|t| self.origin(t)).map(|(a, _)| a.clone());
                let away = copy.task.as_ref().map(|t| format!("{} is not connected.", t.host)).unwrap_or_default();
                let shared = self.is_shared(&on, &copy);
                let name = copy.name().to_string();
                match c {
                    Click::Save => self.two(from, on, String::new(), false, move |a, b| Box::pin(async move { work::change(a.as_ref().ok_or(away)?, &b, &copy, days, hour).await.map(|()| String::new()) })),
                    Click::Turn(go) => self.two(from, on, String::new(), false, move |a, b| Box::pin(async move { work::turn(a.as_deref(), &b, &copy, shared, go).await })),
                    Click::Share(open) => self.two(None, on, String::new(), false, move |_, b| Box::pin(async move { work::share(&b, &copy, open).await.map(|()| String::new()) })),
                    Click::Stop => self.two(from, on, format!("{name} is not renewed any more. It stays as it is."), true, move |a, b| Box::pin(async move { work::stop(a.as_deref(), &b, &copy, shared).await })),
                    _ => {
                        let name = g.get_new_name().trim().to_string();
                        let Some(id) = self.becomes() else { return };
                        let problem = self.nas.list.get(&on).and_then(|o| o.reading.as_ref()).and_then(|r| crawlspace::core::nas::dataset_problem(r, id.rsplit_once('/')?.0, &name));
                        if let Some(why) = problem {
                            return g.set_message(why.into());
                        }
                        if !copy::is_free(&id, &self.taken(&on)) {
                            return g.set_message(format!("There is a dataset called {id} already. Pick another name.").into());
                        }
                        let text = format!("{name} is a dataset like the others now. Open it here to share it.");
                        self.two(from, on, text, true, move |a, b| Box::pin(async move { work::take(a.as_deref(), &b, &copy, shared, &id).await }))
                    }
                }
            }
        }
    }

    fn copy_now(&mut self, on: String, copy: Copy) {
        if self.demo {
            return self.demo_copy(&on, &copy.id);
        }
        let from = copy.task.as_ref().and_then(|t| self.origin(t)).map(|(a, _)| a.clone());
        let away = copy.task.as_ref().map(|t| format!("{} is not connected.", t.host)).unwrap_or_default();
        if !self.nas.is_busy() {
            self.backups.starting = Some(format!("copy {on}/{}", copy.id));
        }
        self.two(from, on, String::new(), false, move |a, b| Box::pin(async move { work::run(a.as_ref().ok_or(away)?, &b, &copy).await.map(|()| String::new()) }));
    }

    /// Work on the TrueNAS with a copy, and on the one that it comes from if that is connected.
    /// `text` is for when it worked, and `ends` closes the page then.
    fn two(&mut self, from: Option<String>, to: String, text: String, ends: bool, job: impl FnOnce(Option<Arc<Nas>>, Arc<Nas>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>> + Send + 'static) {
        if self.nas.is_busy() {
            return;
        }
        if self.demo {
            return self.made_up(from, to, text, ends);
        }
        let client = |a: &String| self.nas.list.get(a).map(|o| o.client.clone());
        let (a, Some(b)) = (from.as_ref().and_then(client), client(&to)) else { return };
        self.nas.copying = true;
        self.rt.spawn(async move {
            let done = job(a.clone(), b.clone()).await;
            // (the shares and pools of the first one did not change)
            let r = b.read().await.ok().map(Box::new);
            let (note, done) = match done {
                Ok(note) => (format!("{text}{note}"), Ok(())),
                Err(why) => (String::new(), Err(why)),
            };
            push(Cmd::Nas(Done::Changed(to, done, r, What::Copy(note, ends))));
        });
        self.show_nas();
    }

    pub fn copy_done(&mut self, why: Option<&str>, text: &str, ends: bool) {
        self.nas.copying = false;
        self.backups.starting = None;
        let Some(w) = &self.main else { return };
        let g = w.global::<Copies>();
        g.set_message(why.unwrap_or_default().into());
        if why.is_none() {
            if ends {
                g.set_of(SharedString::new());
                g.set_opened(SharedString::new());
                self.nas.close();
                w.global::<Shares>().set_opened(SharedString::new());
            }
            if self.on_backups() {
                self.say_sheet(text, false);
            } else {
                self.say_nas(text, false);
            }
        } else if g.get_of().is_empty() && g.get_opened().is_empty() && self.on_backups() {
            // (started from the list, which has no line for it)
            self.say_sheet(why.unwrap_or_default(), true);
        }
        self.look_at_backups();
        self.look_again();
    }

    /// What the same would do, for `--demo`.
    fn made_up(&mut self, from: Option<String>, to: String, text: String, ends: bool) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Copies>();
        let (hour, days) = hour_and_days(&g);
        let of = g.get_of();
        let opened = self.opened().map(|(_, c)| c.id);
        let Some(mut r) = self.nas.list.get(&to).and_then(|o| o.reading.clone()) else { return };
        let r2: &mut Reading = &mut r;
        for id in if of.is_empty() { vec![] } else { self.nas.backing.clone() } {
            let (Some((on, _)), Some(from), id) = (of.split_once('/'), &from, id.as_str()) else { break };
            let task = Task { id: 9, source: id.into(), host: host_of(from).into(), days, hour, went: Went::Running, ..Default::default() };
            let into = self.places(on).into_iter().nth(g.get_place().max(0) as usize).and_then(|p| p.into);
            if let Some(c) = into.and_then(|(id, _)| r2.copies.iter_mut().find(|c| c.id == id)) {
                c.task = Some(task);
                continue;
            }
            let used = self.nas.list.get(on).and_then(|o| o.reading.as_ref()).and_then(|r| r.datasets.iter().find(|d| d.id == id)).map_or(0, |d| d.used);
            let name = copy::target(&[], r2.pools.first().map_or("tank", String::as_str), host_of(from), id);
            r2.copies.push(Copy { path: format!("/mnt/{name}"), id: name, used, task: Some(task), ..Default::default() });
        }
        if let Some(i) = r2.copies.iter().position(|c| Some(&c.id) == opened.as_ref()) {
            if text.contains("like the others") {
                let c = r2.copies.remove(i);
                let id = self.becomes().unwrap_or(c.id);
                r2.datasets.push(crawlspace::core::nas::Dataset { path: format!("/mnt/{id}"), id, used: c.used, ..Default::default() });
            } else if ends {
                r2.copies[i].task = None;
            } else if let Some(t) = &mut r2.copies[i].task {
                (t.hour, t.days) = (hour, days);
            }
        }
        push(Cmd::Nas(Done::Changed(to, Ok(()), Some(Box::new(r)), What::Copy(text, ends))));
    }
}
