//! Reads the TrueNAS servers and the Ubuntu servers in the background, and warns when something
//! gets full or a share is gone.

use super::*;
use crate::{Watch, WarnRow};
use crawlspace::core::copies::Went;
use crawlspace::core::nas::Reading as Read;
use crawlspace::core::ubuntu::{Mount, Report};
use crawlspace::core::watch::{self as eye, Item, Kind, Space, State as Is, Warn};
use std::collections::BTreeMap;

const NAS_EVERY: Duration = Duration::from_secs(600);
const SERVERS_EVERY: Duration = Duration::from_secs(1800);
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
    /// What the servers said last, by user@host.
    seen: BTreeMap<String, (Vec<Mount>, Vec<Space>)>,
}

pub enum News {
    /// The TrueNAS, what was known when it was asked, and what there is.
    Nas(String, Box<Option<Read>>, Result<Box<Read>, String>),
    Server(String, Box<Report>),
}

pub fn wire(g: &Watch<'_>) {
    g.on_edited(|| click(Click::Warn));
}

fn short(address: &str) -> &str {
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
            self.warn("");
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
                    push(Cmd::Watch(News::Server(around.target, Box::new(r))));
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
        }
        self.warn(&looked);
    }

    /// What a server has, from a check or from a look in the background.
    pub fn seen(&mut self, target: &str, r: &Report) {
        self.watch.seen.insert(target.into(), (r.mounts.clone(), r.drives.clone()));
        if !self.settings.known_servers.iter().any(|k| k == target) {
            self.settings.known_servers.push(target.into());
            self.save();
        }
    }

    fn items(&self) -> Vec<Item> {
        let w = &self.settings.warn;
        let mut all = vec![];
        for (address, r) in self.nas.readings() {
            all.extend(r.space.iter().filter_map(|s| eye::space(Kind::Pool, short(address), s, w)));
            all.extend(r.copies.iter().filter_map(|c| c.watch(short(address), chrono::Local::now().timestamp_millis(), w)));
        }
        for h in machines::shown(&self.hosts).filter(|h| h.link == Link::Connected) {
            for n in &h.reading.nodes {
                let on = if h.reading.nodes.len() > 1 { &n.name } else { &h.name };
                all.extend(n.stores.iter().filter_map(|s| eye::space(Kind::Storage, on, s, w)));
            }
        }
        for s in self.servers() {
            let Some((mounts, drives)) = self.watch.seen.get(&s.target) else { continue };
            all.extend(drives.iter().filter_map(|d| eye::space(Kind::Drive, &s.name, d, w)));
            all.extend(mounts.iter().filter_map(|m| eye::share(&s.name, m, w)));
        }
        all
    }

    /// Tells what is new, and shows what is wrong in the panel. `looked`: the server that was just
    /// looked at, or "". Shares count only then, as they have to be away twice.
    pub fn warn(&mut self, looked: &str) {
        let now = self.items();
        let name = self.servers().into_iter().find(|s| s.target == looked).map(|s| format!("share {} ", s.name));
        let count: Vec<Item> = now.iter().filter(|i| !i.key.starts_with("share ") || name.as_ref().is_some_and(|n| i.key.starts_with(n))).cloned().collect();
        let away = self.watch.missing.len();
        let mut told = std::mem::take(&mut self.settings.warned);
        let before = told.clone();
        let news = eye::news(&mut told, &mut self.watch.missing, &count);
        if self.watch.missing.len() > away {
            // (to know soon whether it stays away)
            self.watch.servers_at = Some(Instant::now() + SOON * 3);
        }
        // (machines come and go)
        let extra = told.len().saturating_sub(300);
        told.drain(..extra);
        self.settings.warned = told;
        if self.settings.warned != before {
            self.save();
        }
        if let Some((title, text)) = eye::message(&news).filter(|_| !self.demo) {
            log::info!("warned: {} at once", news.len());
            tray::notify(&title, &text);
        }
        self.show_watch(&now);
    }

    fn show_watch(&self, now: &[Item]) {
        let Some(w) = &self.panel else { return };
        let g = w.global::<Watch>();
        let rows: Vec<_> = self.nas.spaces().flat_map(|(address, space, problem)| view::pools(short(address), space, problem, &self.settings.warn)).collect();
        if let Some(all) = view::renew(&g.get_pools(), rows, |a, b| a.name == b.name && a.on == b.on, |_, r| r) {
            g.set_pools(all);
        }
        // (a pool that is full is red in its own line already)
        let pools: Vec<String> = self.nas.readings().flat_map(|(a, r)| r.space.iter().map(move |s| format!("space {} {}", short(a), s.name))).collect();
        let told = |i: &&Item| i.state == Is::Bad && !pools.contains(&i.key) && (self.demo || self.settings.warned.contains(&i.key));
        let rows: Vec<WarnRow> = now.iter().filter(told).map(|i| WarnRow { title: i.title.as_str().into(), text: i.text.as_str().into() }).collect();
        if let Some(all) = view::renew(&g.get_warnings(), rows, |a, b| a.title == b.title && a.text == b.text, |_, r| r) {
            g.set_warnings(all);
        }
    }

    pub fn show_warn_settings(&self) {
        let Some(w) = &self.main else { return };
        let (g, s) = (w.global::<Watch>(), &self.settings.warn);
        g.set_space(s.space);
        g.set_shares(s.shares);
        g.set_backups(s.backups);
        g.set_limit(eye::LIMITS.iter().position(|l| *l == s.limit).unwrap_or(1) as i32);
    }

    pub fn save_warn_settings(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Watch>();
        let new = Warn { space: g.get_space(), limit: eye::LIMITS[(g.get_limit().max(0) as usize).min(eye::LIMITS.len() - 1)], shares: g.get_shares(), backups: g.get_backups() };
        // (switched on again: what is wrong then is told anew)
        for (on, was, key) in [(new.space, self.settings.warn.space, "space "), (new.shares, self.settings.warn.shares, "share "), (new.backups, self.settings.warn.backups, "copy ")] {
            if on && !was {
                self.settings.warned.retain(|k| !k.starts_with(key));
            }
        }
        self.settings.warn = new;
        self.save();
        self.warn("");
    }
}
