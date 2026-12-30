//! The names of the machines in DNS. A name lasts longer than an address, so SSH goes to the
//! name wherever there is one. The PC's own DNS settings are used, as nslookup does.

use crate::core::machines::Reading;
use crate::core::ssh::valid_host;
use crate::net::unifi::Facts;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Asks DNS. A test puts something else here.
pub trait Dns: Send + Sync {
    /// The name of an address.
    fn name(&self, ip: IpAddr) -> Option<String>;
    /// The addresses of a name.
    fn addresses(&self, name: &str) -> Vec<IpAddr> {
        use std::net::ToSocketAddrs;
        (name, 22).to_socket_addrs().map(|a| a.map(|a| a.ip()).collect()).unwrap_or_default()
    }
    /// Whether SSH answers there.
    fn ssh_at(&self, ip: IpAddr) -> bool {
        TcpStream::connect_timeout(&SocketAddr::new(ip, 22), Duration::from_secs(2)).is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Found {
    /// The name in DNS, if it leads to the machine.
    pub name: Option<String>,
    /// Found by the machine's own name, as Proxmox knows no address. Only where SSH answers.
    pub address: Option<String>,
}

/// The same with the help of UniFi: it knows addresses by MAC, and its DNS page comes first.
pub fn find_with(dns: &dyn Dns, unifi: Option<&Facts>, ip: Option<&str>, macs: &[String], machine: &str) -> Found {
    let Some(u) = unifi else { return find(dns, ip, machine) };
    let known = ip.and_then(|i| i.parse::<IpAddr>().ok());
    let by_mac = if known.is_none() { u.address(macs).filter(|ip| dns.ssh_at(*ip)) } else { None };
    let Some(ip) = known.or(by_mac) else { return find(dns, None, machine) };
    // (this PC may ask another DNS server than UniFi's, so the name is tried)
    let name = u.names(ip, machine).into_iter().find(|n| dns.addresses(n).contains(&ip));
    Found { name: name.or_else(|| find(dns, Some(&ip.to_string()), machine).name), address: by_mac.map(|i| i.to_string()) }
}

/// `ip` is what the guest agent says, `machine` the name in Proxmox.
pub fn find(dns: &dyn Dns, ip: Option<&str>, machine: &str) -> Found {
    match ip.and_then(|i| i.parse::<IpAddr>().ok()) {
        Some(ip) => {
            // only a name that leads back to the same machine is any use
            let name = dns.name(ip).map(|n| n.trim_end_matches('.').to_lowercase());
            Found { name: name.filter(|n| valid_host(n) && n.parse::<IpAddr>().is_err() && dns.addresses(n).contains(&ip)), address: None }
        }
        None if valid_host(machine) => {
            // (a public address would be some web page with the same name)
            let ip = dns.addresses(machine).into_iter().find(|a| matches!(a, IpAddr::V4(v) if v.is_private()));
            match ip.filter(|ip| dns.ssh_at(*ip)) {
                Some(ip) => Found { name: Some(find(dns, Some(&ip.to_string()), machine).name.unwrap_or_else(|| machine.to_lowercase())), address: Some(ip.to_string()) },
                None => Found::default(),
            }
        }
        None => Found::default(),
    }
}

/// Remembers the answers for a while.
#[derive(Default)]
pub struct Names {
    known: Mutex<HashMap<(u32, Option<String>, String), (Found, Instant)>>,
}

impl Names {
    /// Puts the names into the machines that are on. Asks DNS, so not on the UI thread.
    pub fn fill(&self, dns: &dyn Dns, unifi: Option<&Facts>, r: &mut Reading) {
        for m in r.machines.iter_mut().filter(|m| m.running) {
            let key = (m.vmid, m.guest.address.clone(), m.name.clone());
            let before = self.known.lock().unwrap().get(&key).cloned();
            let found = match before {
                Some((f, at)) if at.elapsed() < Duration::from_secs(if f.name.is_some() { 600 } else { 60 }) => f,
                _ => {
                    let f = find_with(dns, unifi, m.guest.address.as_deref(), &m.guest.macs, &m.name);
                    self.known.lock().unwrap().insert(key, (f.clone(), Instant::now()));
                    f
                }
            };
            m.dns = found.name;
            if m.guest.address.is_none() && found.address.is_some() {
                m.guest.address = found.address;
                // SSH answers there, which is all that this says
                m.guest.linux = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::machines::Machine;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Made {
        asked: AtomicUsize,
    }

    impl Dns for Made {
        fn name(&self, ip: IpAddr) -> Option<String> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            match ip.to_string().as_str() {
                "10.0.0.1" => Some("Web.home.arpa.".into()),
                "10.0.0.2" => Some("old.home.arpa".into()),
                "10.0.0.3" => Some("x;reboot".into()),
                _ => None,
            }
        }
        fn addresses(&self, name: &str) -> Vec<IpAddr> {
            let ip = match name {
                "web.home.arpa" => "10.0.0.1",
                "old.home.arpa" => "10.0.0.99",
                "files" => "10.0.0.5",
                "nas.home.arpa" => "10.0.0.7",
                "printer" => "10.0.0.6",
                "example" => "93.184.216.34",
                _ => return vec![],
            };
            vec![ip.parse().unwrap()]
        }
        fn ssh_at(&self, ip: IpAddr) -> bool {
            ip.to_string() != "10.0.0.6"
        }
    }

    #[test]
    fn only_names_that_lead_back() {
        let f = |ip: Option<&str>, m: &str| {
            let f = find(&Made::default(), ip, m);
            (f.name, f.address)
        };
        assert_eq!(f(Some("10.0.0.1"), "x"), (Some("web.home.arpa".into()), None));
        for ip in ["10.0.0.2", "10.0.0.3", "10.0.0.4"] {
            assert_eq!(f(Some(ip), "files"), (None, None), "{ip}");
        }
        // without the guest agent: the machine's own name, where SSH answers in the home network
        assert_eq!(f(None, "files"), (Some("files".into()), Some("10.0.0.5".into())));
        for m in ["printer", "example", "nothing", "a b"] {
            assert_eq!(f(None, m), (None, None), "{m}");
        }
    }

    #[test]
    fn unifi_comes_first() {
        let (dns, u) = (Made::default(), crate::net::unifi::tests::facts());
        let f = |ip: Option<&str>, macs: &[&str], m: &str| {
            let f = find_with(&dns, Some(&u), ip, &macs.iter().map(|m| m.to_string()).collect::<Vec<_>>(), m);
            (f.name.unwrap_or_default(), f.address.unwrap_or_default())
        };
        assert_eq!(f(None, &["bc:24:11:00:00:01"], "x"), ("nas.home.arpa".into(), "10.0.0.7".into()));
        assert_eq!(f(None, &["bc:24:11:00:00:09"], "files"), ("files".into(), "10.0.0.5".into()));
        // www.home.arpa is unknown to the DNS of this PC
        assert_eq!(f(Some("10.0.0.1"), &[], "www").0, "web.home.arpa");
    }

    #[test]
    fn answers_are_remembered() {
        let (names, dns) = (Names::default(), Made::default());
        let m = Machine { vmid: 1, running: true, guest: crate::core::machines::Guest { address: Some("10.0.0.1".into()), ..Default::default() }, ..Default::default() };
        let mut r = Reading { machines: vec![m.clone(), Machine { running: false, vmid: 2, ..m }], ..Default::default() };
        names.fill(&dns, None, &mut r);
        names.fill(&dns, None, &mut r);
        assert_eq!((r.machines[0].dns.as_deref(), &r.machines[1].dns), (Some("web.home.arpa"), &None));
        assert_eq!(dns.asked.load(Ordering::Relaxed), 1);
    }
}
