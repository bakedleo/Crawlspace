//! Reads the TrueNAS servers and the Ubuntu servers in the background, and warns when something
//! gets full or a share is gone.

use super::*;
use crate::{Watch, WarnRow};
use crawlspace::core::copies::Went;
use crawlspace::core::nas::Reading as Read;
use crawlspace::core::ubuntu::{Mount, Report};
use crawlspace::core::watch::{self as eye, Item, Kind, Space, Notify, Place, State as Is};
use std::collections::BTreeMap;

const NAS_EVERY: Duration = Duration::from_secs(600);
const SERVERS_EVERY: Duration = Duration::from_secs(1800);
/// What `warn` gets when the Proxmox hosts were looked at.
const HOSTS: &str = "hosts";
const SOON: Duration = Duration::from_secs(90);

#[derive(Default)]
pub struct State {
    /// When the next look is due. None: right at the start, which reads by itself.
    nas_at: Option<Instant>,
    servers_at: Option<Instant>,
    /// When it was last compared with the limits, which the storage of Proxmox needs.
    compared: Option<Instant>,
    /// Shares that were away at the last look.
    missing: Vec<String>,
    /// What waits until no program fills the screen any more.
    held: Vec<Item>,
    /// What the servers said last, by user@host.
    seen: BTreeMap<String, (Vec<Mount>, Vec<Space>)>,
    /// The apps on them.
    pub apps: BTreeMap<String, Vec<crawlspace::core::apps::App>>,
}

impl State {
    /// The TrueNAS servers are read at the next tick.
    pub fn soon(&mut self) {
        self.nas_at = Some(Instant::now());
    }

    pub fn drives(&self, target: &str) -> Option<&Vec<Space>> {
        self.seen.get(target).map(|s| &s.1)
    }

    pub fn mounts(&self, target: &str) -> Vec<Mount> {
        self.seen.get(target).map(|s| s.0.clone()).unwrap_or_default()
    }
}

pub enum News {
    /// The TrueNAS, what was known when it was asked, and what there is.
    Nas(String, Box<Option<Read>>, Result<Box<Read>, String>),
    Server(String, Box<Report>),
    Apps(String, Vec<crawlspace::core::apps::App>),
}

pub fn short(address: &str) -> &str {
    let host = address.split(':').next().unwrap_or_default();
    if host.parse::<std::net::IpAddr>().is_ok() { host } else { host.split('.').next().unwrap_or(host) }
}

impl App {
    /// Called every two seconds: looks when it is time to.
    pub fn watch(&mut self) {
        if self.demo {
            return;
        }
        let now = Instant::now();
        if self.watch.compared.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            self.watch.compared = Some(now);
            self.warn(HOSTS);
            self.look_at_images(false);
        }
        let at = *self.watch.nas_at.get_or_insert(now + NAS_EVERY);
        // (not under a page that is being worked on)
        if now >= at && !self.nas.is_open() && !self.nas.is_busy() && !self.people.is_busy() {
            self.watch.nas_at = Some(now + NAS_EVERY);
            self.look_at_nas();
        }
        let at = *self.watch.servers_at.get_or_insert(now + SOON);
        if now >= at && !self.nas.is_open() && !self.nas.is_busy() {
            self.watch.servers_at = Some(now + SERVERS_EVERY);
            self.look_at_servers();
        }
    }

    /// To see how a copy that was started gets on.
    pub fn look_again(&mut self) {
        self.watch.nas_at = Some(Instant::now() + Duration::from_secs(8));
    }

    /// For the panel, which should not show what was an hour ago.
    pub fn look_soon(&mut self) {
        let half = Instant::now() + NAS_EVERY - Duration::from_secs(60);
        if self.watch.nas_at.is_some_and(|at| at < half) {
            self.watch.nas_at = Some(Instant::now());
            self.watch();
        }
    }

    fn look_at_nas(&mut self) {
        for (address, client, was) in self.nas.quiet() {
            self.rt.spawn(async move {
                let r = client.read().await.map(Box::new);
                push(Cmd::Watch(News::Nas(address, Box::new(was), r)));
            });
        }
    }

    fn look_at_servers(&mut self) {
        for s in self.servers() {
            let busy = self.care.get(&s.target).is_some_and(|c| c.is_busy()) || !self.updating.is_empty();
            if busy || !self.settings.known_servers.contains(&s.target) {
                continue;
            }
            let around = self.around(&s.id, s.vmid, &s.target, &crawlspace::net::ubuntu::Job::Check);
            self.rt.spawn(async move {
                if let Some(r) = crawlspace::net::ubuntu::watch(&around).await {
                    push(Cmd::Watch(News::Server(around.target.clone(), Box::new(r))));
                    if let Some(apps) = crawlspace::net::ubuntu::apps(&around).await {
                        push(Cmd::Watch(News::Apps(around.target, apps)));
                    }
                }
            });
        }
    }

    pub fn on_watch(&mut self, n: News) {
        let mut looked = String::new();
        let copying = |r: &Read| r.copies.iter().any(|c| c.task.as_ref().is_some_and(|t| t.went == Went::Running));
        match n {
            News::Nas(address, was, r) => {
                let good = r.is_ok();
                if !self.nas.heard(&address, *was, r) {
                    return;
                }
                self.mark_stopped();
                if self.main.is_some() && self.nas.readings().any(|(_, r)| copying(r)) {
                    self.watch.nas_at = Some(Instant::now() + Duration::from_secs(15));
                }
                if !good {
                    self.watch.nas_at = Some(Instant::now() + SOON);
                }
                self.show_nas();
            }
            News::Server(target, r) => {
                self.seen(&target, &r);
                self.care_seen(&target, &r);
                looked = target;
            }
            News::Apps(target, apps) => {
                // (not over the answer of a job that began meanwhile)
                if !self.care.get(&target).is_some_and(|c| c.is_busy()) {
                    self.watch.apps.insert(target.clone(), apps.clone());
                    self.on_care(target.clone(), care::News::Apps(Some(apps)));
                }
                return;
            }
        }
        self.warn(&looked);
    }

    /// What a server has, from a check or from a look in the background.
    pub fn seen(&mut self, target: &str, r: &Report) {
        self.watch.seen.insert(target.into(), (r.mounts.clone(), r.drives.clone()));
        if let Some(apps) = &r.apps {
            self.watch.apps.insert(target.into(), apps.clone());
        }
        if !self.settings.known_servers.iter().any(|k| k == target) {
            self.settings.known_servers.push(target.into());
            self.save();
        }
    }

    pub fn items(&self) -> Vec<Item> {
        let (w, told) = (&self.settings.warn, &self.settings.warned);
        let mut all = vec![];
        for (address, r) in self.nas.readings() {
            let here = || Place::Nas(address.clone());
            all.extend(eye::health(short(address), &r.health, told).into_iter().map(|i| i.at(here())));
            all.extend(r.space.iter().filter_map(|s| eye::space(Kind::Pool, short(address), s, w)).map(|i| i.at(here())));
            all.extend(r.copies.iter().filter_map(|c| Some(c.watch(short(address), chrono::Local::now().timestamp_millis())?.at(Place::Copy(format!("{address}/{}", c.id))))));
        }
        all.extend(self.with_backups(crawlspace::core::backups::watch));
        let shown: Vec<&Host> = machines::shown(&self.hosts).collect();
        // (when nothing at all answers, this PC is not at home, or its own network is off)
        let away = shown.len() + self.nas.list.len() > 1 && shown.iter().all(|h| matches!(h.link, Link::Failed(_))) && self.nas.list.values().all(|o| !o.answers());
        for h in &shown {
            match &h.link {
                Link::Failed(why) if !away => all.extend(eye::host(&h.name, Some(why)).map(|i| i.at(Place::Connections))),
                Link::Connected => {
                    all.extend(eye::host(&h.name, None));
                    if h.reading.nodes.len() > 1 {
                        all.extend(h.reading.nodes.iter().filter_map(|n| eye::host(&n.name, (!n.online).then_some("The other hosts of its cluster say that it is off, or can't be reached."))).map(|i| i.at(Place::Connections)));
                    }
                }
                _ => {}
            }
        }
        for h in shown.iter().filter(|h| h.link == Link::Connected) {
            for n in &h.reading.nodes {
                let on = if h.reading.nodes.len() > 1 { &n.name } else { &h.name };
                all.extend(n.stores.iter().filter_map(|s| eye::space(Kind::Storage, on, s, w)));
            }
        }
        for s in self.servers() {
            let key = format!("{}/{}", self.whole(&s.id), s.vmid);
            if let Some((mounts, drives)) = self.watch.seen.get(&s.target) {
                let here = || Place::Machine(key.clone());
                // (the disk of one that is not on Proxmox can't be made larger from here)
                all.extend(drives.iter().filter_map(|d| eye::space(Kind::Drive, &s.name, d, w)).map(|i| Item { action: if s.id == care::OWN { "" } else { i.action }, ..i.at(here()) }));
                all.extend(mounts.iter().filter_map(|m| eye::share(&s.name, m)).map(|i| i.at(here())));
            }
            if let Some(apps) = self.apps_of(&s.target) {
                let kind = |k: &str| apps.iter().find(|a| k == format!("app {} {}", s.name, a.id)).map(|a| Place::App(key.clone(), a.kind == crawlspace::core::apps::Kind::Container, a.id.clone()));
                all.extend(eye::apps(&s.name, apps, told).into_iter().map(|i| { let at = kind(&i.key).unwrap_or_default(); i.at(at) }));
            }
        }
        all
    }

    /// Tells what is new, and shows what is wrong in the panel. `looked`: the server that was just
    /// looked at, or HOSTS, or "". What has to be away twice counts only then.
    pub fn warn(&mut self, looked: &str) {
        self.mark_stopped();
        let now = self.items();
        let name = self.servers().into_iter().find(|s| s.target == looked).map(|s| s.name);
        let mine = |k: &str| name.as_ref().is_some_and(|n| ["share", "app"].iter().any(|w| k.starts_with(&format!("{w} {n} ")))) || looked == HOSTS && k.starts_with("host ");
        let count: Vec<Item> = now.iter().filter(|i| !eye::needs_two(&i.key) || mine(&i.key)).cloned().collect();
        let away = self.watch.missing.len();
        let mut told = std::mem::take(&mut self.settings.warned);
        let before = told.clone();
        let (mut quiet, mut taken) = (self.settings.dismissed.clone(), self.settings.taken_alerts.clone());
        for (address, r) in self.nas.readings() {
            eye::take_dismissed(&mut quiet, &mut taken, short(address), &r.health, &now, chrono::Utc::now().timestamp());
        }
        // (a dismissed one that got worse is news again)
        let back = eye::stay_dismissed(&mut quiet, &now);
        told.retain(|k| !back.contains(k));
        let mut news = eye::news(&mut told, &mut self.watch.missing, &count);
        news.retain(|i| !quiet.iter().any(|d| d.key == i.key));
        if self.watch.missing.len() > away && looked != HOSTS {
            // (to know soon whether it stays away)
            self.watch.servers_at = Some(Instant::now() + SOON * 3);
        }
        // (machines come and go)
        let extra = told.len().saturating_sub(300);
        told.drain(..extra);
        self.settings.warned = told;
        let changed = (&quiet, &taken) != (&self.settings.dismissed, &self.settings.taken_alerts);
        (self.settings.dismissed, self.settings.taken_alerts) = (quiet, taken);
        if self.settings.warned != before || changed {
            self.save();
        }
        self.tell_problems(news, &now);
        self.show_watch(&now);
    }

    /// Notifications of Windows. What can wait does so while a program fills the screen.
    fn tell_problems(&mut self, news: Vec<Item>, now: &[Item]) {
        let w = &self.settings.warn;
        if self.demo || w.about == Notify::Nothing {
            self.watch.held.clear();
            return;
        }
        self.watch.held.extend(news);
        // (some are over by now)
        self.watch.held.retain(|h| now.iter().any(|i| i.key == h.key && i.state == Is::Bad));
        if self.watch.held.is_empty() {
            return;
        }
        let full = w.quiet && sys::is_full_screen();
        let (tell, held): (Vec<Item>, Vec<Item>) = std::mem::take(&mut self.watch.held).into_iter().partition(|i| !full || i.is_critical());
        self.watch.held = held;
        if let Some((title, text)) = eye::message(&tell) {
            log::info!("warned: {} at once", tell.len());
            tray::notify(&title, &text);
        }
    }

    /// Something that the user started failed.
    pub(super) fn tell_problem(&self, title: &str, text: &str) {
        let w = &self.settings.warn;
        if !self.demo && w.about != Notify::Nothing && !(w.quiet && sys::is_full_screen()) {
            tray::notify(title, text);
        }
    }

    /// Something that took long is done.
    pub(super) fn finished(&self, title: &str, text: &str) {
        let w = &self.settings.warn;
        if !self.demo && w.about == Notify::All && !(w.quiet && sys::is_full_screen()) {
            tray::notify(title, text);
        }
    }

    fn show_watch(&self, now: &[Item]) {
        self.show_sheets();
        let Some(w) = &self.panel else { return };
        let g = w.global::<Watch>();
        let rows: Vec<_> = self.nas.spaces().flat_map(|(address, space, problem)| view::pools(short(address), space, problem, self.settings.warn.limit)).collect();
        if let Some(all) = view::renew(&g.get_pools(), rows, |a, b| a.name == b.name && a.on == b.on, |_, r| r) {
            g.set_pools(all);
        }
        // (a pool that is full is red in its own line already)
        let pools: Vec<String> = self.nas.readings().flat_map(|(a, r)| r.space.iter().map(move |s| format!("space {} {}", short(a), s.name))).collect();
        let told = |i: &&Item| i.state == Is::Bad && !pools.contains(&i.key) && (self.demo || self.settings.warned.contains(&i.key)) && !self.is_dismissed(&i.key);
        let mut rows: Vec<WarnRow> = now.iter().filter(told).map(|i| WarnRow { title: i.title.as_str().into(), text: i.text.as_str().into(), key: i.key.as_str().into(), opens: i.place != Place::Nowhere }).collect();
        // (the machines are what the panel is for: the overview has room for all of them)
        if rows.len() > 3 {
            let more = rows.len() - 2;
            rows.truncate(2);
            rows.push(WarnRow { title: format!("{more} More Warnings").into(), text: "The overview has all of them".into(), key: SharedString::new(), opens: true });
        }
        if let Some(all) = view::renew(&g.get_warnings(), rows, |a, b| a.key == b.key, |_, r| r) {
            g.set_warnings(all);
        }
    }
}
