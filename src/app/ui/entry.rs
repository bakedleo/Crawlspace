//! The IP address and the DNS name of a machine that exists, as UniFi keeps them, and Refresh.

use super::*;
use crawlspace::net::unifi::{Fault, How};

/// What is known before the user changes something.
#[derive(Debug, Clone, PartialEq)]
pub struct Before {
    /// The machine, and what the text boxes start with.
    r: Reservation,
    /// Its address is suggested, not one that it has.
    suggested: bool,
    /// The address that it has now.
    now: Option<std::net::Ipv4Addr>,
}

pub enum Done {
    /// The text boxes can be filled in, with a line about it.
    Read(String, u32, Result<(Before, String), String>),
    /// It is written. The machine restarts if the user picked that.
    Written(String, u32, bool, Result<(), Fault>),
}

#[derive(Debug)]
pub enum Click {
    Open(String, u32),
    /// The DNS name, the address, whether to restart, and whether to take the name from another.
    Save(String, String, bool, bool),
    Refresh,
}

pub fn wire(m: &Machines) {
    let send = |c| click(super::Click::Entry(c));
    m.on_fix(move |id, vmid| send(Click::Open(id.into(), vmid as u32)));
    m.on_fix_now(move |dns, ip, restart, take| send(Click::Save(dns.into(), ip.into(), restart, take)));
    m.on_refresh(move || send(Click::Refresh));
}

impl App {
    pub fn on_entry_click(&mut self, c: Click) {
        match c {
            Click::Open(id, vmid) => self.open_entry(id, vmid),
            Click::Save(dns, ip, restart, take) => self.save_entry(dns, ip, restart, take),
            Click::Refresh => {
                // (the answers of DNS and UniFi are remembered for some minutes)
                self.typed_known.clear();
                self.own_asked.clear();
                for run in self.runs.values() {
                    run.fresh.store(true, std::sync::atomic::Ordering::Relaxed);
                    run.wake.notify_one();
                }
                self.check_unifi();
                self.put_typed();
            }
        }
    }

    pub(super) fn open_entry(&mut self, id: String, vmid: u32) {
        let found = self.hosts.iter().find(|h| h.id == id).and_then(|h| h.machine(vmid)).map(|m| (m.node.clone(), m.name.clone(), m.address().map(String::from).or(m.unnamed.as_ref().map(|(n, _)| n.clone()))));
        let (Some((node, name, dns)), Some(run), Some((_, unifi))) = (found, self.runs.get(&id), self.unifi.clone()) else { return };
        self.fix = Some((id.clone(), vmid, None));
        self.show_entry("Asking UniFi…", false);
        let dns = dns.or_else(|| self.settings.names.dns_name(&name)).unwrap_or_default();
        let first = self.first_ip(&format!("{id}/{node}"));
        let (client, rt) = (run.client.clone(), self.rt.clone());
        let (names, starts, known) = self.for_suggestion();
        rt.spawn(async move {
            let r = async {
                let mac = client.mac(&node, vmid).await.map_err(|e| e.for_people().to_string())?;
                let macs = [mac.clone()];
                let kept = unifi.entries(&macs).await.map_err(|e| e.text().to_string())?.into_iter().next().unwrap_or_default();
                let now = unifi.addresses(&macs).await.ok().and_then(|a| a.first().map(|a| a.1));
                let dns = if kept.dns.is_empty() { dns } else { kept.dns.clone() };
                let mut b = Before { r: Reservation { name, mac, ip: std::net::Ipv4Addr::UNSPECIFIED, dns }, suggested: false, now };
                let has = |now: Option<std::net::Ipv4Addr>| now.map(|i| format!(" It has {i} now.")).unwrap_or_default();
                if let Ok(ip) = kept.ip.parse() {
                    b.r.ip = ip;
                    let text = if kept.dns.is_empty() { "UniFi reserves this address for it, without a DNS name." } else { "This is what UniFi has for it." };
                    return Ok((b, text.to_string()));
                }
                b.suggested = true;
                let Some(first) = first else {
                    return Ok((b, format!("UniFi reserves no address for it yet.{} Type the one it should get.", has(now))));
                };
                let mut known = known;
                known.extend(unifi.used().await.map_err(|e| e.text().to_string())?);
                let ip = tokio::task::spawn_blocking(move || names::suggest(&sys::WindowsDns, first, &starts, &names, &known)).await.unwrap_or(None);
                b.r.ip = ip.unwrap_or(b.r.ip);
                Ok((b, format!("UniFi reserves no address for it yet.{}{}", has(now), if ip.is_some() { " The one below is the first free one for its host." } else { " No free one was found, so type one." })))
            };
            let r = r.await;
            push(Cmd::Entry(Done::Read(id, vmid, r)));
        });
    }

    fn save_entry(&mut self, dns: String, ip: String, restart: bool, take: bool) {
        let Some((id, vmid, Some(b))) = self.fix.clone() else { return };
        let Some((_, unifi)) = self.unifi.clone() else { return };
        let dns = dns.trim().trim_end_matches('.').to_lowercase();
        if !ssh::valid_host(&dns) || dns.contains(':') || crawlspace::core::settings::is_ip(&dns) || dns == "localhost" {
            return self.show_entry("Type the DNS name that it should have, such as files.lan.", false);
        }
        let Some(ip) = ip.trim().parse::<std::net::Ipv4Addr>().ok().filter(|i| i.is_private()) else {
            return self.show_entry("The IP address does not look right. UniFi takes no DNS name without one.", false);
        };
        // (UniFi does not know the address of one that has a fixed one inside)
        let other = self.hosts.iter().flat_map(|h| &h.reading.machines).find(|m| m.guest.address.as_deref() == Some(&ip.to_string()) && Some(ip) != b.now && ip != b.r.ip);
        if let Some(m) = other {
            return self.show_entry(&format!("{ip} belongs to {} ({}). Type another address.", m.name, m.place()), false);
        }
        let new = Reservation { ip, dns, ..b.r.clone() };
        let ask = Some(ip) != b.now && (b.suggested || ip != b.r.ip);
        self.show_entry("Writing it into UniFi…", false);
        self.fix = Some((id.clone(), vmid, Some(b)));
        for g in self.all_machines() {
            g.set_fix_ready(false);
        }
        self.rt.spawn(async move {
            // something without an entry in UniFi can have it, too
            let there = if ask { tokio::task::spawn_blocking(move || sys::WindowsDns.ping(ip) || sys::WindowsDns.ssh_at(ip.into())).await.unwrap_or(false) } else { false };
            let r = if there {
                Err(Fault::Taken(format!("Something answers at {ip} already. Type another address.")))
            } else {
                unifi.reserve(&new, if take { How::Move } else { How::Edit }).await
            };
            push(Cmd::Entry(Done::Written(id, vmid, restart, r)));
        });
    }

    pub fn on_entry(&mut self, d: Done) {
        match d {
            Done::Read(id, vmid, r) => {
                if !matches!(&self.fix, Some((i, v, None)) if *i == id && *v == vmid) {
                    return;
                }
                match r {
                    Ok((b, text)) => {
                        for g in self.all_machines() {
                            g.set_fix_dns(b.r.dns.as_str().into());
                            let ip: SharedString = if b.r.ip.is_unspecified() { SharedString::new() } else { b.r.ip.to_string().into() };
                            g.set_fix_dns_was(b.r.dns.as_str().into());
                            g.set_fix_ip_was(ip.clone());
                            g.set_fix_ip(ip);
                        }
                        self.fix = Some((id, vmid, Some(b)));
                        self.show_entry(&text, false);
                    }
                    Err(why) => self.show_entry(&why, false),
                }
            }
            Done::Written(id, vmid, restart, r) => match r {
                Ok(()) => {
                    self.fix = None;
                    self.show_entry("", false);
                    self.notice(if restart { "Saved in UniFi. The machine restarts now." } else { "Saved in UniFi." }, false);
                    self.on_entry_click(Click::Refresh);
                    self.open_entry(id.clone(), vmid);
                    if restart {
                        self.act(id, vmid, 2);
                    }
                }
                Err(why) => {
                    log::warn!("UniFi: machine {vmid}: {}", why.text());
                    self.show_entry(why.text(), matches!(why, Fault::Held(_)));
                }
            },
        }
    }

    fn all_machines(&self) -> Vec<Machines<'_>> {
        self.main.iter().map(|w| w.global::<Machines>()).collect()
    }

    /// `held`: another device has the name, and the user can move it.
    pub(super) fn show_entry(&self, text: &str, held: bool) {
        let ready = matches!(&self.fix, Some((_, _, Some(_))));
        for g in self.all_machines() {
            g.set_fix_text(text.into());
            g.set_fix_ready(ready);
            g.set_fix_held(held);
        }
    }
}
