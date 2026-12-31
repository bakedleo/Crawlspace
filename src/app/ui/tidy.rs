//! Removing machines, cleaning up after one that was not finished, and the entries in UniFi whose
//! machine is gone.

use super::*;
use crate::{LeftoverRow, UnfinishedRow};
use crawlspace::core::create::Step;
use crawlspace::core::settings::Unfinished;
use crawlspace::net::remove::{self, Removal};
use crawlspace::net::unifi::Found;

/// Something that was clicked.
#[derive(Debug)]
pub enum Click {
    /// Asks about a machine.
    Ask(String, u32),
    Now,
    CloseNotice,
    /// Of a machine that was not finished, by its MAC address.
    CleanUp(String),
    Keep(String),
    /// The machine on the page for a new one.
    CleanUpNew,
    FindLeft,
    RemoveLeft(String),
}

/// What came back.
pub enum Done {
    Asked(String, u32, Result<Removal, String>),
    /// Whether the machine is gone, and what to say.
    Removed(String, u32, Result<String, (bool, String)>),
    CleanedUp(String, Result<String, String>),
    Left(Result<Vec<Found>, String>),
    LeftRemoved(String, Result<(), String>),
}

#[derive(Default)]
pub struct Tidy {
    /// The machine that the user is asked about, and what would go.
    removal: Option<(String, u32, Option<Removal>)>,
    /// Being cleaned up, by MAC address.
    cleaning: Option<String>,
    left: Vec<Found>,
    left_busy: bool,
}

impl Tidy {
    pub fn is_busy(&self) -> bool {
        self.cleaning.is_some() || self.left_busy
    }
}

fn told(c: Click) {
    super::click(super::Click::Tidy(c));
}

fn done(d: Done) {
    push(Cmd::Tidy(d));
}

pub fn wire_machines(m: &Machines) {
    m.on_remove(|id, vmid| told(Click::Ask(id.into(), vmid as u32)));
    m.on_remove_now(|| told(Click::Now));
    m.on_close_notice(|| told(Click::CloseNotice));
    m.on_clean_up(|mac| told(Click::CleanUp(mac.into())));
    m.on_keep(|mac| told(Click::Keep(mac.into())));
}

pub fn wire_main(w: &MainWindow) {
    w.on_find_left(|| told(Click::FindLeft));
    w.on_remove_left(|mac| told(Click::RemoveLeft(mac.into())));
}

pub fn wire_new(w: &New<'_>) {
    w.on_clean_up(|| told(Click::CleanUpNew));
}

/// What goes and what stays.
fn question(r: &Removal, twice: bool) -> String {
    let disks = match &r.disks[..] {
        [] => String::new(),
        [one] => format!(" and its disk ({one})"),
        all => format!(" and its {} disks ({})", all.len(), all.join(", ")),
    };
    let entry = match (&r.unifi, &r.entries[..]) {
        (Some(why), _) => format!(" Its entry in UniFi stays: {why}"),
        (None, []) if !r.shared.is_empty() => " Its entry in UniFi stays, because another machine has the same MAC address.".into(),
        (None, []) => String::new(),
        (None, all) => {
            let about: Vec<String> = all.iter().map(about).collect();
            format!(" Its entry in UniFi goes too: {}.", about.join("; "))
        }
    };
    format!("This deletes {}, VM {} on {}{disks}, for good.{entry} Its backups stay. Type {} to confirm.", r.name, r.vmid, r.node, confirm(r, twice))
}

/// What has to be typed: the name, or the number when there are more with this name.
fn confirm(r: &Removal, twice: bool) -> String {
    if twice { r.vmid.to_string() } else { r.name.clone() }
}

fn about(e: &Found) -> String {
    let parts: Vec<&str> = [e.ip.as_str(), e.dns.as_str()].into_iter().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { e.name.clone() } else { parts.join(", ") }
}

impl App {
    pub fn on_tidy_click(&mut self, c: Click) {
        match c {
            Click::Ask(id, vmid) => self.ask_removal(id, vmid),
            Click::Now => self.remove_now(),
            Click::CloseNotice => self.notice("", false),
            Click::CleanUp(mac) => self.clean_up(mac, false),
            Click::Keep(mac) => {
                self.settings.unfinished.retain(|u| u.mac != mac);
                self.save();
                self.show_unfinished();
            }
            Click::CleanUpNew => {
                if let Some(m) = self.making.as_ref().filter(|m| m.failed.is_some()) {
                    // (nothing of it is kept when it stopped before anything was made)
                    let (mac, u) = (m.plan.mac.clone(), self.unfinished_of(m));
                    if !self.settings.unfinished.iter().any(|x| x.mac == mac) {
                        self.settings.unfinished.push(u);
                    }
                    self.clean_up(mac, true);
                }
            }
            Click::FindLeft => {
                if let Some((clients, unifi)) = self.for_leftovers() {
                    self.rt.spawn(async move { done(Done::Left(remove::leftovers(&clients, &unifi).await)) });
                }
            }
            Click::RemoveLeft(mac) => {
                let Some(e) = self.tidy.left.iter().find(|e| e.mac == mac).cloned() else { return };
                if let Some((clients, unifi)) = self.for_leftovers() {
                    self.rt.spawn(async move { done(Done::LeftRemoved(mac, remove::remove_leftover(&clients, &unifi, &e).await)) });
                }
            }
        }
    }

    pub fn on_tidy(&mut self, d: Done) {
        match d {
            Done::Asked(id, vmid, r) => {
                if !matches!(&self.tidy.removal, Some((i, v, None)) if *i == id && *v == vmid) {
                    return;
                }
                let text = match &r {
                    Ok(r) => question(r, self.is_twice(&r.name)),
                    Err(why) => why.clone(),
                };
                self.tidy.removal = Some((id, vmid, r.ok()));
                self.show_removal(&text);
            }
            Done::Removed(id, vmid, r) => {
                self.tidy.removal = None;
                self.show_removal("");
                if let Some(w) = self.main.as_ref().filter(|w| w.get_ask() == 5) {
                    w.set_ask(0);
                    if r.is_ok() {
                        w.set_opened(SharedString::new());
                    }
                }
                if matches!(r, Ok(_) | Err((true, _))) {
                    // (its number can be given to another machine, which must not get its name)
                    if let Some(key) = self.host(&id).map(|h| h.key(vmid)) {
                        self.settings.addresses.remove(&key);
                    }
                    self.save();
                    if let Some(h) = self.host(&id) {
                        h.reading.machines.retain(|m| m.vmid != vmid);
                    }
                }
                self.read_again(&id);
                match r {
                    Ok(text) => self.notice(&text, false),
                    Err((_, why)) => {
                        log::warn!("removing machine {vmid}: {why}");
                        self.notice(&why, true);
                    }
                }
                self.show_state();
            }
            Done::CleanedUp(mac, r) => {
                self.tidy.cleaning = None;
                if r.is_ok() {
                    if let Some(u) = self.settings.unfinished.iter().find(|u| u.mac == mac).cloned() {
                        self.read_again(&u.connection);
                    }
                    self.settings.unfinished.retain(|u| u.mac != mac);
                    self.save();
                }
                let (text, bad) = match &r {
                    Ok(t) => (t, false),
                    Err(t) => (t, true),
                };
                // it is said in the window where it was clicked
                let here = self.making.as_ref().is_some_and(|m| m.plan.mac == mac);
                match self.new_page().filter(|w| here && w.get_open()) {
                    Some(w) => {
                        w.set_clean_text(text.into());
                        w.set_cleaning(if bad { 4 } else { 3 });
                    }
                    None => self.notice(text, bad),
                }
                if here && !bad {
                    self.making = None;
                    self.show_making();
                }
                self.show_unfinished();
            }
            Done::Left(r) => {
                self.tidy.left_busy = false;
                let text = match &r {
                    Ok(all) if all.is_empty() => "Nothing is left over.".to_string(),
                    Ok(_) => "UniFi keeps these for machines that none of your Proxmox servers has. If you have a Proxmox server that is not on this page, its machines can be among them.".to_string(),
                    Err(why) => why.clone(),
                };
                self.tidy.left = r.unwrap_or_default();
                self.show_left(&text);
            }
            Done::LeftRemoved(mac, r) => {
                self.tidy.left_busy = false;
                let text = match r {
                    Ok(()) => {
                        let name = self.tidy.left.iter().find(|e| e.mac == mac).map(|e| e.name.clone()).unwrap_or_default();
                        self.tidy.left.retain(|e| e.mac != mac);
                        format!("The entry of {name} is deleted.")
                    }
                    Err(why) => why,
                };
                self.show_left(&text);
            }
        }
    }

    fn read_again(&self, id: &str) {
        if let Some(run) = self.runs.get(id) {
            run.wake.notify_one();
        }
    }

    // ---- a machine

    fn ask_removal(&mut self, id: String, vmid: u32) {
        let Some(h) = self.host(&id) else { return };
        let Some(m) = h.machine(vmid).filter(|m| !m.running).cloned() else { return };
        self.tidy.removal = Some((id.clone(), vmid, None));
        self.show_removal("Looking at the machine…");
        if self.demo {
            let r = Removal { node: m.node, vmid, name: m.name, disks: vec!["scsi0 on local-lvm".into()], ..Default::default() };
            return done(Done::Asked(id, vmid, Ok(r)));
        }
        let Some(client) = self.runs.get(&id).map(|r| r.client.clone()) else { return };
        let unifi = self.unifi.as_ref().map(|(_, u)| u.clone());
        self.rt.spawn(async move {
            let r = remove::look(&client, unifi.as_deref(), &m.node, vmid).await;
            done(Done::Asked(id, vmid, r));
        });
    }

    fn remove_now(&mut self) {
        let Some((id, vmid, Some(r))) = self.tidy.removal.clone() else { return };
        self.tidy.removal = Some((id.clone(), vmid, None));
        self.show_removal(&format!("Deleting {}…", r.name));
        if self.demo {
            slint::Timer::single_shot(Duration::from_secs(1), move || done(Done::Removed(id, vmid, Ok(format!("{} and its disks are deleted.", r.name)))));
            return;
        }
        let Some(client) = self.runs.get(&id).map(|r| r.client.clone()) else { return };
        // (without an answer before, the entry was said to stay)
        let unifi = self.unifi.as_ref().map(|(_, u)| u.clone()).filter(|_| r.unifi.is_none());
        self.rt.spawn(async move {
            let gone = remove::remove(&client, unifi.as_deref(), &r).await;
            done(Done::Removed(id, vmid, gone));
        });
    }

    fn show_removal(&self, text: &str) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Machines>();
        let r = self.tidy.removal.as_ref().and_then(|(_, _, r)| r.as_ref()).map(|r| confirm(r, self.is_twice(&r.name)));
        g.set_remove_text(text.into());
        g.set_remove_name(r.unwrap_or_default().into());
    }

    fn is_twice(&self, name: &str) -> bool {
        machines::shown(&self.hosts).flat_map(|h| &h.reading.machines).filter(|m| m.name == name).count() > 1
    }

    pub(super) fn notice(&self, text: &str, bad: bool) {
        log::debug!("the notice {}", if text.is_empty() { "goes" } else { "is there" });
        if let Some(w) = &self.main {
            w.global::<Machines>().set_notice(text.into());
            w.global::<Machines>().set_notice_bad(bad);
        }
    }

    // ---- one that was not finished

    fn unfinished_of(&self, m: &Making) -> Unfinished {
        Unfinished { connection: self.making_on.clone(), name: m.plan.name.clone(), mac: m.plan.mac.clone(), ip: m.plan.ip.clone(), dns: m.plan.dns.clone() }
    }

    /// Writes down what there may be of a machine, until it is finished.
    pub fn note_unfinished(&mut self, m: &Making) {
        let steps = m.plan.steps();
        // (what comes after that can fail, but the machine works, and may be in use)
        let works = steps.iter().position(|s| matches!(s, Step::SetUp)).is_some_and(|i| m.done > i);
        let begun = match steps.get(m.done) {
            _ if works => false,
            None | Some(Step::Download) => false,
            // (this step only fails before it has written anything)
            Some(Step::Reserve) => m.failed.is_none(),
            _ => true,
        };
        let there = self.settings.unfinished.iter().any(|u| u.mac == m.plan.mac);
        if begun && !there {
            let u = self.unfinished_of(m);
            self.settings.unfinished.push(u);
        } else if !begun && there {
            self.settings.unfinished.retain(|u| u.mac != m.plan.mac);
        }
        if begun != there {
            self.save();
        }
        self.show_unfinished();
    }

    pub fn show_unfinished(&self) {
        let Some(w) = &self.main else { return };
        let rows = self.settings.unfinished.iter().filter(|u| !self.making.as_ref().is_some_and(|m| m.plan.mac == u.mac && !m.finished()));
        let rows: Vec<UnfinishedRow> = rows
            .map(|u| UnfinishedRow {
                mac: u.mac.as_str().into(),
                name: u.name.as_str().into(),
                details: [u.mac.as_str(), &u.ip, &u.dns].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ").into(),
                busy: self.tidy.cleaning.as_ref() == Some(&u.mac),
            })
            .collect();
        let g = w.global::<Machines>();
        if let Some(all) = view::renew(&g.get_unfinished(), rows, |a, b| a.mac == b.mac, |_, r| r) {
            g.set_unfinished(all);
        }
    }

    fn clean_up(&mut self, mac: String, fresh: bool) {
        if self.tidy.cleaning.is_some() || self.making.as_ref().is_some_and(|m| m.plan.mac == mac && m.running()) {
            return;
        }
        let Some(u) = self.settings.unfinished.iter().find(|u| u.mac == mac).cloned() else { return };
        self.tidy.cleaning = Some(mac.clone());
        if let Some(w) = self.new_page().filter(|_| self.making.as_ref().is_some_and(|m| m.plan.mac == mac)) {
            w.set_cleaning(2);
        }
        self.show_unfinished();
        if self.demo {
            slint::Timer::single_shot(Duration::from_secs(1), move || done(Done::CleanedUp(mac, Ok(format!("{} and its disks are deleted.", u.name)))));
            return;
        }
        let Some(client) = self.runs.get(&u.connection).map(|r| r.client.clone()) else {
            return done(Done::CleanedUp(mac, Err("Its server is not on the Connections page any more. Press Keep to forget about it.".into())));
        };
        let unifi = self.unifi.as_ref().map(|(_, u)| u.clone());
        self.rt.spawn(async move {
            let r = remove::clean_up(&client, unifi.as_deref(), &u.name, &mac, fresh).await;
            done(Done::CleanedUp(mac, r));
        });
    }

    pub fn is_cleaning(&self) -> bool {
        self.tidy.cleaning.is_some()
    }

    // ---- entries in UniFi

    /// The connections to all servers and to UniFi, when all of them work.
    fn for_leftovers(&mut self) -> Option<(Vec<Arc<Client>>, Arc<Unifi>)> {
        if self.tidy.left_busy {
            return None;
        }
        let all_on = !self.hosts.is_empty() && self.hosts.iter().all(|h| h.link == Link::Connected);
        let clients: Vec<Arc<Client>> = self.settings.connections.iter().filter_map(|c| Some(self.runs.get(&c.id)?.client.clone())).collect();
        let Some((_, unifi)) = self.unifi.as_ref().filter(|_| all_on && clients.len() == self.hosts.len()) else {
            self.show_left("All your Proxmox servers must be connected for this, so that no entry of a machine that exists is taken for one that is left over.");
            return None;
        };
        let unifi = unifi.clone();
        self.tidy.left_busy = true;
        self.show_left("Looking…");
        Some((clients, unifi))
    }

    fn show_left(&self, text: &str) {
        let Some(w) = &self.main else { return };
        let rows: Vec<LeftoverRow> = self.tidy.left.iter().map(|e| LeftoverRow { mac: e.mac.as_str().into(), name: e.name.as_str().into(), details: about(e).into() }).collect();
        w.set_leftovers(ModelRc::new(slint::VecModel::from(rows)));
        w.set_left_text(text.into());
        w.set_left_busy(self.tidy.left_busy);
    }
}
