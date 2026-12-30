//! The Proxmox servers and their machines, as the windows show them.

/// What the user can ask of a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    ShutDown,
    Restart,
    ForceStop,
}

impl Action {
    /// The order of the buttons in the windows (`act` in ui/machines.slint).
    pub fn from_index(i: i32) -> Option<Action> {
        [Action::Start, Action::ShutDown, Action::Restart, Action::ForceStop].get(usize::try_from(i).ok()?).copied()
    }

    /// The last part of the Proxmox API path.
    pub fn verb(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::ShutDown => "shutdown",
            Action::Restart => "reboot",
            Action::ForceStop => "stop",
        }
    }

    pub fn busy_text(self) -> &'static str {
        match self {
            Action::Start => "Starting",
            Action::ShutDown => "Shutting down",
            Action::Restart => "Restarting",
            Action::ForceStop => "Stopping",
        }
    }

    pub fn failed_text(self) -> &'static str {
        match self {
            Action::Start => "It did not start.",
            Action::ShutDown => "It did not shut down. Force Stop turns it off like pulling the plug.",
            Action::Restart => "It did not restart.",
            Action::ForceStop => "It did not stop.",
        }
    }

    /// Whether a machine that is on or off can be asked this.
    pub fn fits(self, running: bool) -> bool {
        running != (self == Action::Start)
    }
}

/// What a machine says about itself through its guest agent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Guest {
    pub address: Option<String>,
    /// Such as "Ubuntu 26.04 LTS".
    pub system: Option<String>,
    /// Linux, so SSH can be expected.
    pub linux: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Machine {
    pub vmid: u32,
    /// The Proxmox node it is on.
    pub node: String,
    pub name: String,
    pub running: bool,
    /// Its host does not answer, so nobody knows its state.
    pub away: bool,
    pub cpus: u32,
    pub memory: u64,
    pub guest: Guest,
    /// Its name in DNS, once that is known to lead to it.
    pub dns: Option<String>,
    /// The name in DNS that it should have, when that one does not lead to it.
    pub unnamed: Option<(String, Unnamed)>,
    /// The name in DNS that the user typed for it, and whether DNS knows it.
    pub typed: Option<(String, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unnamed {
    /// DNS does not know the name.
    Unknown,
    /// The name leads to another machine.
    Elsewhere,
}

/// One host: a server of its own, or a part of a cluster.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Node {
    pub name: String,
    pub address: Option<String>,
    pub online: bool,
    pub memory_used: u64,
    pub memory: u64,
    pub storage_used: u64,
    pub storage: u64,
}

/// One Proxmox server or cluster, as read at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    pub version: String,
    /// Different for every cluster and for every server of its own.
    pub id: String,
    /// The name of the cluster; empty for a server of its own.
    pub cluster: String,
    /// Too few hosts of the cluster are on, and Proxmox refuses every change.
    pub no_majority: bool,
    pub nodes: Vec<Node>,
    pub machines: Vec<Machine>,
    /// The hosts of the cluster with their certificates, for when this one is off.
    pub peers: Vec<crate::core::settings::Peer>,
    /// The host that answered, when it is not the one from the settings.
    pub instead: String,
    /// What the token may not do; see settings::lacking.
    pub lacking: Vec<&'static str>,
}

/// A heading in the windows with its machines below: one host.
pub struct Part<'a> {
    pub title: String,
    pub summary: String,
    pub memory: String,
    pub failed: bool,
    pub machines: Vec<&'a Machine>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Connecting,
    Connected,
    /// What happened and what happens next, for the user.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    /// The id of its connection in the settings.
    pub id: String,
    pub name: String,
    pub address: String,
    pub link: Link,
    /// Kept while the server does not answer, so the list does not jump.
    pub reading: Reading,
    /// Machines with something going on, or whose last action failed.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub vmid: u32,
    pub what: Progress,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Busy(Action),
    Failed(Action),
}

/// The color of a dot. The numbers are the ones in ui/shared.slint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    Good = 0,
    Busy = 1,
    Problem = 2,
    Idle = 3,
}

impl Host {
    pub fn new(id: &str, name: &str, address: &str) -> Host {
        Host { id: id.into(), name: name.into(), address: address.into(), link: Link::Connecting, reading: Reading::default(), notes: vec![] }
    }

    pub fn machine(&self, vmid: u32) -> Option<&Machine> {
        self.reading.machines.iter().find(|m| m.vmid == vmid)
    }

    /// The name under which the settings keep something about a machine. The same through every
    /// host of a cluster.
    pub fn key(&self, vmid: u32) -> String {
        format!("{}/{vmid}", if self.reading.id.is_empty() { &self.id } else { &self.reading.id })
    }

    pub fn note(&self, vmid: u32) -> Option<&Progress> {
        self.notes.iter().find(|n| n.vmid == vmid).map(|n| &n.what)
    }

    pub fn is_busy(&self, vmid: u32) -> bool {
        matches!(self.note(vmid), Some(Progress::Busy(_)))
    }

    pub fn set_note(&mut self, vmid: u32, what: Option<Progress>) {
        self.notes.retain(|n| n.vmid != vmid);
        if let Some(what) = what {
            self.notes.push(Note { vmid, what });
        }
    }

    /// The state of a machine: a dot and the word beside it.
    pub fn state(&self, m: &Machine) -> (Dot, &'static str) {
        match self.note(m.vmid) {
            Some(Progress::Busy(a)) => (Dot::Busy, a.busy_text()),
            Some(Progress::Failed(_)) => (Dot::Problem, "Problem"),
            None if self.link != Link::Connected || m.away => (Dot::Idle, "Not known"),
            None if m.running => (Dot::Good, "Running"),
            None => (Dot::Idle, "Stopped"),
        }
    }

    /// Whether something can be asked of the machine now.
    pub fn usable(&self, m: &Machine) -> bool {
        self.link == Link::Connected && !self.is_busy(m.vmid) && !m.away && !self.reading.no_majority
    }

    /// The hosts with their machines. A server of its own goes by the name the user gave it, the
    /// hosts of a cluster by their own.
    pub fn parts(&self) -> Vec<Part<'_>> {
        let r = &self.reading;
        let whole = |summary: String, memory: &str, failed| vec![Part { title: self.name.clone(), summary, memory: memory.into(), failed, machines: r.machines.iter().collect() }];
        match &self.link {
            Link::Connecting => return whole(format!("Connecting to {}…", self.address), "Connecting…", false),
            Link::Failed(why) => return whole(why.clone(), "Not connected", true),
            Link::Connected => {}
        }
        let several = r.nodes.len() > 1;
        r.nodes
            .iter()
            .map(|n| {
                let mut summary = if several { format!("Proxmox {}.", r.version) } else { format!("Proxmox {} at {}.", r.version, self.address) };
                let mut memory = String::new();
                if !n.online {
                    summary = "This host does not answer.".into();
                    memory = "Not connected".into();
                } else if n.memory > 0 {
                    memory = format!("{} of {} memory", number(n.memory_used, n.memory), size(n.memory));
                    summary += &format!(" Using {memory}");
                    if n.storage > 0 {
                        summary += &format!(" and {} of {} storage", size(n.storage_used), size(n.storage));
                    }
                    summary.push('.');
                }
                if n.online && r.no_majority {
                    summary = "Too few hosts of the cluster are on, so Proxmox allows no changes until more of them are back.".into();
                }
                Part {
                    title: if several { n.name.clone() } else { self.name.clone() },
                    summary,
                    memory,
                    failed: !n.online || r.no_majority,
                    machines: r.machines.iter().filter(|m| m.node == n.name).collect(),
                }
            })
            .collect()
    }
}

/// The connection that stands for the same cluster as this one, if that is another one. A cluster
/// that is connected through two of its hosts is shown once: by the first that answers.
pub fn same_as<'a>(hosts: &'a [Host], h: &Host) -> Option<&'a Host> {
    let same = || hosts.iter().filter(|o| !h.reading.id.is_empty() && o.reading.id == h.reading.id);
    same().find(|o| o.link == Link::Connected).or(same().next()).filter(|o| o.id != h.id)
}

/// The connections without those that show the same machines again.
pub fn shown(hosts: &[Host]) -> impl Iterator<Item = &Host> {
    hosts.iter().filter(|h| same_as(hosts, h).is_none())
}

impl Machine {
    /// The line under its name.
    pub fn details(&self) -> String {
        let mut parts: Vec<String> = vec![];
        parts.extend(self.guest.system.clone());
        parts.extend(self.address().map(String::from));
        parts.push(if self.cpus == 1 { "1 CPU".into() } else { format!("{} CPUs", self.cpus) });
        parts.push(size(self.memory));
        parts.join(", ")
    }

    /// Its name in DNS, where it is reached: the one the user typed, unless DNS does not know it.
    pub fn address(&self) -> Option<&str> {
        let typed = self.typed.as_ref().filter(|(_, known)| *known).map(|(a, _)| a.as_str());
        typed.or(self.dns.as_deref())
    }

    /// The line about that, when the machine is opened in the list.
    pub fn about_address(&self) -> String {
        match (&self.typed, self.address(), &self.unnamed) {
            (Some((t, false)), ..) if t.parse::<std::net::IpAddr>().is_ok() => "Type a DNS name. Crawlspace does not use IP addresses.".into(),
            (Some((t, false)), Some(a), _) => format!("DNS does not know {t}, so SSH goes to {a}."),
            (Some((t, false)), None, _) => format!("DNS does not know {t}."),
            (_, Some(a), _) => format!("SSH goes to {a}."),
            (_, None, Some((n, Unnamed::Unknown))) => format!("DNS does not know {n}. Add it there, or type the name that this machine has."),
            (_, None, Some((n, Unnamed::Elsewhere))) => format!("DNS sends {n} to another machine. Correct it there, or type the name that this machine has."),
            (_, None, None) if self.running => "Type the DNS name of this machine for SSH.".into(),
            _ => String::new(),
        }
    }

    pub fn can_ssh(&self) -> bool {
        let typed = self.typed.as_ref().is_some_and(|(_, known)| *known);
        self.running && (typed || self.guest.linux && self.dns.is_some())
    }
}

/// The state of everything, for the tray icon and the top of the windows.
pub fn overview(hosts: &[Host]) -> (Dot, String) {
    if hosts.is_empty() {
        return (Dot::Idle, "Not set up yet".into());
    }
    let hosts: Vec<&Host> = shown(hosts).collect();
    let failed: Vec<&&Host> = hosts.iter().filter(|h| matches!(h.link, Link::Failed(_))).collect();
    if let [one] = failed[..] {
        return (Dot::Problem, format!("{} is not connected", one.name));
    }
    if !failed.is_empty() {
        return (Dot::Problem, format!("{} of {} servers are not connected", failed.len(), hosts.len()));
    }
    if let Some(n) = hosts.iter().flat_map(|h| &h.reading.nodes).find(|n| !n.online) {
        return (Dot::Problem, format!("{} does not answer", n.name));
    }
    if hosts.iter().any(|h| h.link == Link::Connecting) {
        return (Dot::Busy, "Connecting…".into());
    }
    let machines = || hosts.iter().flat_map(|h| h.reading.machines.iter().map(move |m| (h, m)));
    let all = machines().count();
    let on = machines().filter(|(_, m)| m.running).count();
    let dot = if machines().any(|(h, m)| matches!(h.note(m.vmid), Some(Progress::Failed(_)))) {
        Dot::Problem
    } else if machines().any(|(h, m)| h.is_busy(m.vmid)) {
        Dot::Busy
    } else {
        Dot::Good
    };
    (dot, format!("{on} of {all} machines running"))
}

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

fn round(v: f64) -> String {
    if v < 9.95 && (v - v.round()).abs() > 0.05 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// "8 GB" or "1.8 TB".
pub fn size(bytes: u64) -> String {
    let gb = bytes as f64 / GB;
    if gb >= 1000.0 {
        format!("{} TB", round(gb / 1024.0))
    } else if gb < 1.0 {
        format!("{:.0} MB", gb * 1024.0)
    } else {
        format!("{} GB", round(gb))
    }
}

/// The part in use, without its unit when the whole has the same one.
fn number(part: u64, whole: u64) -> String {
    let (p, w) = (size(part), size(whole));
    match (p.split_once(' '), w.split_once(' ')) {
        (Some((n, a)), Some((_, b))) if a == b => n.to_string(),
        _ => p,
    }
}

/// Made-up servers for `--demo` and for pictures.
pub fn demo() -> Vec<Host> {
    let gb = |n: u64| n * GB as u64;
    let m = |vmid, name: &str, system: Option<&str>, last: u8, running, cpus, memory| Machine {
        vmid,
        node: "pve".into(),
        name: name.into(),
        running,
        away: false,
        cpus,
        memory: gb(memory),
        guest: Guest { address: (running && last > 0).then(|| format!("192.168.1.{last}")), system: system.map(String::from), linux: system.is_some_and(|s| s.starts_with("Ubuntu")) },
        dns: (running && last > 0).then(|| format!("{name}.home.arpa")),
        unnamed: None,
        typed: None,
    };
    let host = |id: &str, name: &str, last: u8, mem: (u64, u64), disk: (u64, u64), machines| Host {
        link: Link::Connected,
        reading: Reading {
            version: "9.3".into(),
            id: id.into(),
            nodes: vec![Node { name: "pve".into(), address: None, online: true, memory_used: gb(mem.0), memory: gb(mem.1), storage_used: gb(disk.0), storage: gb(disk.1) }],
            machines,
            ..Default::default()
        },
        ..Host::new(id, name, &format!("pve{}.home.arpa", last - 9))
    };
    vec![
        host(
            "attic",
            "Attic",
            10,
            (18, 64),
            (310, 1843),
            vec![
                m(101, "media-server", Some("Ubuntu 26.04 LTS"), 21, true, 4, 8),
                m(102, "home-assistant", Some("Home Assistant OS"), 22, true, 2, 4),
                m(103, "test-bench", None, 0, false, 2, 4),
            ],
        ),
        host("basement", "Basement", 11, (9, 32), (120, 900), vec![m(101, "files", Some("Ubuntu 26.04 LTS"), 31, true, 2, 4), m(102, "web", Some("Ubuntu 24.04.3 LTS"), 32, true, 2, 2)]),
    ]
}

/// What an action does to a made-up machine once it is done.
pub fn demo_done(host: &mut Host, vmid: u32, a: Action) {
    host.set_note(vmid, None);
    if let Some(m) = host.reading.machines.iter_mut().find(|m| m.vmid == vmid) {
        m.running = matches!(a, Action::Start | Action::Restart);
        if m.running && m.guest.address.is_none() {
            m.dns = Some(format!("{}.home.arpa", m.name));
            m.guest = Guest { address: Some(format!("192.168.1.{}", 40 + vmid % 100)), system: Some("Ubuntu 26.04 LTS".into()), linux: true };
        }
    }
}

/// The demo's new machine, as if it had been made.
pub fn demo_made(host: &mut Host, p: &crate::core::create::Plan) {
    let ubuntu = p.is_ubuntu();
    host.reading.machines.push(Machine {
        vmid: p.vmid.unwrap_or_else(|| host.reading.machines.iter().map(|m| m.vmid).max().unwrap_or(100) + 1),
        node: p.node.clone(),
        name: p.name.clone(),
        running: true,
        away: false,
        cpus: p.cpus,
        memory: p.memory_gb as u64 * GB as u64,
        guest: Guest { address: None, system: ubuntu.then(|| p.system.label()), linux: ubuntu },
        dns: ubuntu.then(|| p.dns.clone()),
        unnamed: None,
        typed: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(8 << 30), "8 GB");
        assert_eq!(size(512 << 20), "512 MB");
        assert_eq!(size(1843 << 30), "1.8 TB");
        assert_eq!(size((25 << 30) / 10), "2.5 GB");
        assert_eq!(number(18 << 30, 64 << 30), "18");
        assert_eq!(number(512 << 20, 64 << 30), "512 MB");
    }

    #[test]
    fn lines_of_the_demo() {
        let h = &demo()[0];
        assert_eq!(h.parts()[0].summary, "Proxmox 9.3 at pve1.home.arpa. Using 18 of 64 GB memory and 310 GB of 1.8 TB storage.");
        assert_eq!(h.reading.machines[0].details(), "Ubuntu 26.04 LTS, media-server.home.arpa, 4 CPUs, 8 GB");
        assert_eq!(h.reading.machines[2].details(), "2 CPUs, 4 GB");
        assert!(h.reading.machines[0].can_ssh() && !h.reading.machines[1].can_ssh());
    }

    #[test]
    fn overview_shows_the_worst() {
        let mut hosts = demo();
        assert_eq!(overview(&hosts), (Dot::Good, "4 of 5 machines running".into()));
        hosts[0].set_note(101, Some(Progress::Busy(Action::Restart)));
        assert_eq!(overview(&hosts).0, Dot::Busy);
        hosts[1].set_note(102, Some(Progress::Failed(Action::Start)));
        assert_eq!(overview(&hosts).0, Dot::Problem);
        hosts[1].link = Link::Failed("No answer.".into());
        assert_eq!(overview(&hosts), (Dot::Problem, "Basement is not connected".into()));
        assert_eq!(overview(&[]).0, Dot::Idle);
    }

    /// One cluster of two hosts, connected through each of them.
    fn cluster() -> Vec<Host> {
        let mut all = demo();
        let mut one = all.remove(0);
        let other = all.remove(0);
        one.reading.id = "c1".into();
        one.reading.nodes[0].name = "pve1".into();
        one.reading.nodes.push(Node { name: "pve2".into(), address: Some("192.168.1.11".into()), ..other.reading.nodes[0].clone() });
        one.reading.machines.iter_mut().for_each(|m| m.node = "pve1".into());
        one.reading.machines.push(Machine { vmid: 201, node: "pve2".into(), ..other.reading.machines[0].clone() });
        let two = Host { reading: one.reading.clone(), ..other };
        vec![one, two]
    }

    #[test]
    fn a_cluster_is_shown_once_with_a_heading_for_each_host() {
        let mut hosts = cluster();
        assert_eq!(shown(&hosts).map(|h| h.id.as_str()).collect::<Vec<_>>(), ["attic"]);
        assert_eq!(same_as(&hosts, &hosts[1]).unwrap().name, "Attic");
        assert_eq!(overview(&hosts).1, "3 of 4 machines running");
        let parts = hosts[0].parts();
        assert_eq!(parts.iter().map(|p| (p.title.as_str(), p.machines.len())).collect::<Vec<_>>(), [("pve1", 3), ("pve2", 1)]);
        assert!(parts[1].summary.starts_with("Proxmox 9.3. Using"));
        // the first way is lost: the second one stands for the cluster
        hosts[0].link = Link::Failed("No answer.".into());
        assert_eq!(shown(&hosts).map(|h| h.id.as_str()).collect::<Vec<_>>(), ["basement"]);
        assert_eq!(overview(&hosts).0, Dot::Good);
        // servers whose number is not known are never taken for the same
        hosts.iter_mut().for_each(|h| h.reading.id.clear());
        assert_eq!(shown(&hosts).count(), 2);
    }

    #[test]
    fn a_host_that_is_off_and_a_lost_majority() {
        let mut h = cluster().remove(0);
        h.reading.nodes[1].online = false;
        h.reading.machines[3].away = true;
        assert_eq!(h.state(&h.reading.machines[3]), (Dot::Idle, "Not known"));
        assert!(!h.usable(&h.reading.machines[3]) && h.usable(&h.reading.machines[0]));
        assert!(h.parts()[1].failed && !h.parts()[0].failed);
        assert_eq!(overview(&[h.clone()]), (Dot::Problem, "pve2 does not answer".into()));
        h.reading.no_majority = true;
        assert!(!h.usable(&h.reading.machines[0]) && h.parts()[0].summary.contains("no changes"));
    }

    #[test]
    fn a_machine_of_a_lost_server_is_not_called_running() {
        let mut h = demo().remove(0);
        h.link = Link::Failed("No answer.".into());
        assert_eq!(h.state(&h.reading.machines[0]), (Dot::Idle, "Not known"));
    }

    #[test]
    fn ssh_goes_to_a_name() {
        let mut m = demo()[0].reading.machines[0].clone();
        assert_eq!(m.about_address(), "SSH goes to media-server.home.arpa.");
        m.typed = Some(("media".into(), true));
        assert_eq!(m.address(), Some("media"));
        m.typed = Some(("wrong".into(), false));
        assert_eq!(m.about_address(), "DNS does not know wrong, so SSH goes to media-server.home.arpa.");
        m.dns = None;
        m.typed = None;
        m.unnamed = Some(("media".into(), Unnamed::Unknown));
        assert_eq!((m.address(), m.can_ssh()), (None, false));
        assert!(m.about_address().starts_with("DNS does not know media. Add it"));
        // a typed name makes up for a guest agent that is not there
        let mut m = demo()[0].reading.machines[1].clone();
        assert!(!m.can_ssh());
        m.typed = Some(("ha".into(), true));
        assert!(m.can_ssh());
    }

    #[test]
    fn actions_fit_the_state() {
        assert!(Action::Start.fits(false) && !Action::Start.fits(true));
        for a in [Action::ShutDown, Action::Restart, Action::ForceStop] {
            assert!(a.fits(true) && !a.fits(false));
        }
        assert_eq!(Action::from_index(3), Some(Action::ForceStop));
        assert_eq!(Action::from_index(-1), None);
    }

    #[test]
    fn demo_machines_change_state() {
        let mut h = demo().remove(0);
        demo_done(&mut h, 101, Action::ShutDown);
        assert!(!h.machine(101).unwrap().running);
        demo_done(&mut h, 103, Action::Start);
        assert!(h.machine(103).unwrap().can_ssh());
    }
}
