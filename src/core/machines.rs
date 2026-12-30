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
    pub cpus: u32,
    pub memory: u64,
    pub guest: Guest,
}

/// One Proxmox server (or cluster), as read at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    pub version: String,
    pub memory_used: u64,
    pub memory: u64,
    pub storage_used: u64,
    pub storage: u64,
    pub machines: Vec<Machine>,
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
            None if self.link != Link::Connected => (Dot::Idle, "Not known"),
            None if m.running => (Dot::Good, "Running"),
            None => (Dot::Idle, "Stopped"),
        }
    }

    /// The line under the server's name.
    pub fn summary(&self) -> String {
        match &self.link {
            Link::Connecting => format!("Connecting to {}…", self.address),
            Link::Failed(why) => why.clone(),
            Link::Connected => {
                let r = &self.reading;
                let mut s = format!("Proxmox {} at {}.", r.version, self.address);
                if r.memory > 0 {
                    s += &format!(" Using {} of {} memory", number(r.memory_used, r.memory), size(r.memory));
                    if r.storage > 0 {
                        s += &format!(" and {} of {} storage", size(r.storage_used), size(r.storage));
                    }
                    s.push('.');
                }
                s
            }
        }
    }

    pub fn memory_line(&self) -> String {
        let r = &self.reading;
        match self.link {
            Link::Connected if r.memory > 0 => format!("{} of {} memory", number(r.memory_used, r.memory), size(r.memory)),
            Link::Connected => String::new(),
            Link::Connecting => "Connecting…".into(),
            Link::Failed(_) => "Not connected".into(),
        }
    }
}

impl Machine {
    /// The line under its name.
    pub fn details(&self) -> String {
        let mut parts: Vec<String> = vec![];
        parts.extend(self.guest.system.clone());
        parts.extend(self.guest.address.clone());
        parts.push(if self.cpus == 1 { "1 CPU".into() } else { format!("{} CPUs", self.cpus) });
        parts.push(size(self.memory));
        parts.join(", ")
    }

    pub fn can_ssh(&self) -> bool {
        self.running && self.guest.linux && self.guest.address.is_some()
    }
}

/// The state of everything, for the tray icon and the top of the windows.
pub fn overview(hosts: &[Host]) -> (Dot, String) {
    if hosts.is_empty() {
        return (Dot::Idle, "Not set up yet".into());
    }
    let failed: Vec<&Host> = hosts.iter().filter(|h| matches!(h.link, Link::Failed(_))).collect();
    if let [one] = failed[..] {
        return (Dot::Problem, format!("{} is not connected", one.name));
    }
    if !failed.is_empty() {
        return (Dot::Problem, format!("{} of {} servers are not connected", failed.len(), hosts.len()));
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
        cpus,
        memory: gb(memory),
        guest: Guest { address: (running && last > 0).then(|| format!("192.168.1.{last}")), system: system.map(String::from), linux: system.is_some_and(|s| s.starts_with("Ubuntu")) },
    };
    let host = |id: &str, name: &str, last: u8, mem: (u64, u64), disk: (u64, u64), machines| Host {
        link: Link::Connected,
        reading: Reading { version: "9.3".into(), memory_used: gb(mem.0), memory: gb(mem.1), storage_used: gb(disk.0), storage: gb(disk.1), machines },
        ..Host::new(id, name, &format!("192.168.1.{last}"))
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
            m.guest = Guest { address: Some(format!("192.168.1.{}", 40 + vmid % 100)), system: Some("Ubuntu 26.04 LTS".into()), linux: true };
        }
    }
}

/// The demo's new machine, as if it had been made.
pub fn demo_made(host: &mut Host, p: &crate::core::create::Plan) {
    let ubuntu = p.is_ubuntu();
    host.reading.machines.push(Machine {
        vmid: host.reading.machines.iter().map(|m| m.vmid).max().unwrap_or(100) + 1,
        node: p.node.clone(),
        name: p.name.clone(),
        running: true,
        cpus: p.cpus,
        memory: p.memory_gb as u64 * GB as u64,
        guest: Guest { address: ubuntu.then(|| p.address.clone()), system: ubuntu.then(|| p.system.label()), linux: ubuntu },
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
        assert_eq!(h.summary(), "Proxmox 9.3 at 192.168.1.10. Using 18 of 64 GB memory and 310 GB of 1.8 TB storage.");
        assert_eq!(h.reading.machines[0].details(), "Ubuntu 26.04 LTS, 192.168.1.21, 4 CPUs, 8 GB");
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

    #[test]
    fn a_machine_of_a_lost_server_is_not_called_running() {
        let mut h = demo().remove(0);
        h.link = Link::Failed("No answer.".into());
        assert_eq!(h.state(&h.reading.machines[0]), (Dot::Idle, "Not known"));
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
