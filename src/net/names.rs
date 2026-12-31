//! The names of the machines in DNS. SSH goes to a name, never to an address. The PC's own DNS
//! settings are used, as nslookup does.

use crate::core::machines::{Reading, Unnamed};
use crate::core::pattern::Pattern;
use crate::core::ssh::valid_host;
use crate::net::proxmox::Client;
use crate::net::unifi::Unifi;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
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
    /// Whether anything answers a ping there.
    fn ping(&self, _ip: Ipv4Addr) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Found {
    /// The name in DNS, if it leads to the machine.
    pub name: Option<String>,
    /// SSH answers there, though Proxmox knows nothing about the system in it.
    pub ssh: bool,
    /// Why the name that it should have is not the one.
    pub unnamed: Option<(String, Unnamed)>,
}

/// `ip` is what the guest agent says, `should` the names that follow from the one in Proxmox.
pub fn find(dns: &dyn Dns, ip: Option<&str>, should: &[String]) -> Found {
    let ip = ip.and_then(|i| i.parse::<IpAddr>().ok());
    let mut found = Found::default();
    for s in should {
        let all = dns.addresses(s);
        let unnamed = match ip {
            Some(ip) if all.contains(&ip) => return Found { name: Some(s.into()), ..Default::default() },
            _ if all.is_empty() => Some((s.to_string(), Unnamed::Unknown)),
            Some(_) => Some((s.to_string(), Unnamed::Elsewhere)),
            // (a public address would be some web page with the same name)
            None => match all.into_iter().find(|a| matches!(a, IpAddr::V4(v) if v.is_private())) {
                Some(ip) => return Found { name: Some(s.into()), ssh: dns.ssh_at(ip), unnamed: None },
                None => Some((s.to_string(), Unnamed::Elsewhere)),
            },
        };
        // (the first is the one it should have)
        found.unnamed = found.unnamed.or(unnamed);
    }
    // the name that DNS has for its address, if it leads back there
    let other = ip.and_then(|ip| {
        let n = dns.name(ip)?.trim_end_matches('.').to_lowercase();
        (valid_host(&n) && n.parse::<IpAddr>().is_err() && dns.addresses(&n).contains(&ip)).then_some(n)
    });
    if other.is_some() {
        return Found { name: other, ..Default::default() };
    }
    found
}

/// Remembers the answers for a while.
#[derive(Default)]
pub struct Names {
    known: Mutex<HashMap<(u32, Option<String>, Vec<String>), (Found, Instant)>>,
}

impl Names {
    /// Puts the names into the machines that are on. Asks DNS, so not on the UI thread.
    pub fn fill(&self, dns: &dyn Dns, pattern: &Pattern, r: &mut Reading) {
        for m in r.machines.iter_mut().filter(|m| m.running) {
            let should = pattern.dns_names(&m.name);
            let key = (m.vmid, m.guest.address.clone(), should.clone());
            let before = self.known.lock().unwrap().get(&key).cloned();
            let found = match before {
                Some((f, at)) if at.elapsed() < Duration::from_secs(if f.name.is_some() { 600 } else { 60 }) => f,
                _ => {
                    let f = find(dns, m.guest.address.as_deref(), &should);
                    self.known.lock().unwrap().insert(key, (f.clone(), Instant::now()));
                    f
                }
            };
            m.dns = found.name;
            m.unnamed = found.unnamed;
            m.guest.linux |= found.ssh && !m.guest.windows;
        }
        one_name_each(r);
    }
}

/// The addresses of machines that have no guest agent, by their MAC addresses in UniFi. Without
/// this only the name says where such a machine is, and it can lead to another one.
#[derive(Default)]
pub struct Located {
    /// By number: the address, and whether SSH answers there.
    known: HashMap<u32, (Ipv4Addr, bool)>,
    /// The machines that UniFi was asked about.
    asked: Option<(Vec<u32>, Instant)>,
}

impl Located {
    pub fn put(&self, r: &mut Reading) {
        for m in r.machines.iter_mut().filter(|m| m.running && m.guest.address.is_none()) {
            if let Some((ip, ssh)) = self.known.get(&m.vmid) {
                m.guest.address = Some(ip.to_string());
                m.guest.linux |= *ssh && !m.guest.windows;
            }
        }
    }

    /// Asks when there is a new one, and again now and then. `r` is as Proxmox gave it. True when
    /// it learned something.
    pub async fn ask(&mut self, r: &Reading, client: &Client, unifi: &Unifi) -> bool {
        let silent: Vec<_> = r.machines.iter().filter(|m| m.running && m.guest.address.is_none()).collect();
        let ids: Vec<u32> = silent.iter().map(|m| m.vmid).collect();
        self.known.retain(|k, _| ids.contains(k));
        let again = match &self.asked {
            None => true,
            Some((old, at)) => at.elapsed() > Duration::from_secs(if ids.iter().all(|i| old.contains(i)) { 300 } else { 30 }),
        };
        if ids.is_empty() || !again {
            return false;
        }
        self.asked = Some((ids, Instant::now()));
        let mut macs = vec![];
        for m in silent {
            if let Ok(mac) = client.mac(&m.node, m.vmid).await {
                macs.push((m.vmid, mac));
            }
        }
        let all = match unifi.addresses(&macs.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>()).await {
            Ok(all) => all,
            Err(e) => {
                log::info!("addresses of machines without a guest agent: {}", e.text());
                return false;
            }
        };
        let mut new = HashMap::new();
        for (vmid, mac) in macs {
            if let Some((_, ip)) = all.iter().find(|(m, _)| *m == mac) {
                let ssh = tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect((*ip, 22))).await.is_ok_and(|c| c.is_ok());
                new.insert(vmid, (*ip, ssh));
            }
        }
        let changed = new != self.known;
        self.known = new;
        changed
    }
}

/// Two machines with the same name in Proxmox should have the same one in DNS, which can only
/// lead to one of them: the one that has its address, as its guest agent says.
fn one_name_each(r: &mut Reading) {
    let mut by_name: HashMap<String, (usize, bool)> = HashMap::new();
    for m in r.machines.iter().filter(|m| m.running) {
        if let Some(n) = &m.dns {
            let e = by_name.entry(n.to_lowercase()).or_default();
            *e = (e.0 + 1, e.1 || m.guest.address.is_some());
        }
    }
    for m in r.machines.iter_mut().filter(|m| m.guest.address.is_none()) {
        let Some((n, (count, sure))) = m.dns.clone().and_then(|n| Some((n.clone(), *by_name.get(&n.to_lowercase())?))) else { continue };
        if count > 1 {
            m.dns = None;
            m.unnamed = Some((n, if sure { Unnamed::Elsewhere } else { Unnamed::Shared }));
        }
    }
}

/// Why an address should not be given to a new machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// DNS has this name for it.
    Named(String),
    Answers,
}

impl Taken {
    pub fn text(&self) -> String {
        match self {
            Taken::Named(n) => format!("It belongs to {n} already."),
            Taken::Answers => "Something answers there already.".into(),
        }
    }
}

pub fn taken(dns: &dyn Dns, ip: Ipv4Addr) -> Option<Taken> {
    // (a reservation shows in DNS also while its machine is off)
    if let Some(n) = dns.name(ip.into()) {
        return Some(Taken::Named(n.trim_end_matches('.').to_lowercase()));
    }
    (dns.ping(ip) || dns.ssh_at(ip.into())).then_some(Taken::Answers)
}

/// Where the addresses for the machines on a host start: right after its own.
pub fn after(host: Ipv4Addr) -> Option<Ipv4Addr> {
    (host.octets()[3] < 254 && host.is_private()).then(|| Ipv4Addr::from(u32::from(host) + 1))
}

/// The first address from `first` up that nothing seems to have. It ends before the next of
/// `starts`, where the addresses of another host begin, or with the last one of the network.
/// `names` are those of all known machines, off or on, and `known` their addresses.
pub fn suggest(dns: &dyn Dns, first: Ipv4Addr, starts: &[Ipv4Addr], names: &[String], known: &[Ipv4Addr]) -> Option<Ipv4Addr> {
    let last = Ipv4Addr::from(u32::from(first) | 0xff);
    let end = starts.iter().filter(|s| **s > first).min().copied().unwrap_or(last).min(last);
    let mut used: HashSet<IpAddr> = known.iter().map(|k| IpAddr::V4(*k)).collect();
    used.extend(names.iter().flat_map(|n| dns.addresses(n)));
    (u32::from(first)..u32::from(end)).map(Ipv4Addr::from).filter(|ip| !used.contains(&IpAddr::V4(*ip))).find(|ip| taken(dns, *ip).is_none())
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
                "files.lan" => "10.0.0.5",
                "printer.lan" => "10.0.0.6",
                "twin.lan" => "10.0.0.20",
                "example.lan" => "93.184.216.34",
                _ => return vec![],
            };
            vec![ip.parse().unwrap()]
        }
        fn ssh_at(&self, ip: IpAddr) -> bool {
            ip.to_string() == "10.0.0.5"
        }
        fn ping(&self, ip: Ipv4Addr) -> bool {
            ip.to_string() == "10.0.0.7"
        }
    }

    #[test]
    fn only_names_that_lead_to_the_machine() {
        let f = |ip: Option<&str>, s: &str| find(&Made::default(), ip, &[s.to_string()]);
        let named = |n: &str, ssh| Found { name: Some(n.into()), ssh, unnamed: None };
        let not = |n: &str, u| Found { unnamed: Some((n.into(), u)), ..Default::default() };
        assert_eq!(f(Some("10.0.0.5"), "files.lan"), named("files.lan", false));
        // its address has another name, which leads back
        assert_eq!(f(Some("10.0.0.1"), "files.lan"), named("web.home.arpa", false));
        assert_eq!(f(Some("10.0.0.2"), "files.lan"), not("files.lan", Unnamed::Elsewhere));
        for ip in ["10.0.0.2", "10.0.0.3", "10.0.0.4"] {
            assert_eq!(f(Some(ip), "new.lan"), not("new.lan", Unnamed::Unknown), "{ip}");
        }
        // without the guest agent
        assert_eq!(f(None, "files.lan"), named("files.lan", true));
        assert_eq!(f(None, "printer.lan"), named("printer.lan", false));
        assert_eq!(f(None, "example.lan"), not("example.lan", Unnamed::Elsewhere));
        assert_eq!(find(&Made::default(), None, &[]), Found::default());
        // one of several
        let several = |ip| find(&Made::default(), ip, &["new.lan".into(), "files.lan".into()]);
        assert_eq!(several(Some("10.0.0.5")), named("files.lan", false));
        assert_eq!(several(Some("10.0.0.4")), not("new.lan", Unnamed::Unknown));
    }

    #[test]
    fn answers_are_remembered() {
        let (names, dns) = (Names::default(), Made::default());
        let m = Machine { vmid: 1, running: true, guest: crate::core::machines::Guest { address: Some("10.0.0.1".into()), ..Default::default() }, ..Default::default() };
        let mut r = Reading { machines: vec![m.clone(), Machine { running: false, vmid: 2, ..m }], ..Default::default() };
        names.fill(&dns, &Pattern::same(), &mut r);
        names.fill(&dns, &Pattern::same(), &mut r);
        assert_eq!((r.machines[0].dns.as_deref(), &r.machines[1].dns), (Some("web.home.arpa"), &None));
        assert_eq!(dns.asked.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn unifi_says_which_machine_has_the_name() {
        let client = crate::net::proxmox::tests::server(|line, _| {
            let mac = if line.contains("/1/") { "BC:24:11:00:00:01" } else { "BC:24:11:00:00:99" };
            (200, format!(r#"{{"data":{{"net0":"virtio={mac},bridge=vmbr0"}}}}"#))
        })
        .await;
        let (unifi, _) = crate::net::unifi::tests::gateway(99, true).await;
        let m = |vmid| Machine { vmid, node: "a".into(), name: "twin.lan".into(), running: true, ..Default::default() };
        let mut r = Reading { machines: vec![m(1), m(2)], ..Default::default() };
        let mut located = Located::default();
        assert!(located.ask(&r, &client, &unifi).await);
        assert!(!located.ask(&r, &client, &unifi).await);
        located.put(&mut r);
        assert_eq!((r.machines[0].guest.address.as_deref(), &r.machines[1].guest.address), (Some("10.0.0.20"), &None));
        Names::default().fill(&Made::default(), &Pattern::same(), &mut r);
        assert_eq!((r.machines[0].dns.as_deref(), r.machines[1].unnamed.as_ref().map(|u| u.1)), (Some("twin.lan"), Some(Unnamed::Elsewhere)));
    }

    #[test]
    fn a_name_leads_to_one_machine() {
        let m = |vmid, ip: Option<&str>| Machine { vmid, name: "files.lan".into(), running: true, guest: crate::core::machines::Guest { address: ip.map(String::from), ..Default::default() }, ..Default::default() };
        let named = |all: Vec<Machine>| {
            let mut r = Reading { machines: all, ..Default::default() };
            Names::default().fill(&Made::default(), &Pattern::same(), &mut r);
            r.machines.iter().map(|m| (m.dns.is_some(), m.unnamed.as_ref().map(|(_, u)| *u))).collect::<Vec<_>>()
        };
        assert_eq!(named(vec![m(1, None), Machine { running: false, ..m(2, None) }])[0], (true, None));
        assert_eq!(named(vec![m(1, None), m(2, None)]), [(false, Some(Unnamed::Shared)); 2]);
        assert_eq!(named(vec![m(1, None), m(2, Some("10.0.0.5"))]), [(false, Some(Unnamed::Elsewhere)), (true, None)]);
    }

    #[test]
    fn the_first_free_address() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let s = |first, starts: &[&str], names: &[&str], known: &[&str]| {
            suggest(&Made::default(), ip(first), &starts.iter().map(|s| ip(s)).collect::<Vec<_>>(), &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(), &known.iter().map(|s| ip(s)).collect::<Vec<_>>())
        };
        // 1 to 3 have names, 4 is of a machine on Proxmox, 5 answers SSH, 6 is known by its name, 7 answers a ping
        assert_eq!(s("10.0.0.1", &["10.0.0.1", "10.0.0.100"], &["printer.lan"], &["10.0.0.4"]), Some(ip("10.0.0.8")));
        assert_eq!(s("10.0.0.1", &["10.0.0.5"], &[], &["10.0.0.4"]), None);
        assert_eq!(s("10.0.0.254", &[], &[], &[]), Some(ip("10.0.0.254")));
        assert_eq!(s("10.0.0.254", &[], &[], &["10.0.0.254"]), None);
    }
}
