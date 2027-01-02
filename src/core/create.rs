//! A new virtual machine: what a Proxmox node offers, what the user picked, and what that means
//! for Proxmox and for Ubuntu. The steps are carried out in net/create.rs.

use crate::core::ubuntu::Share;
use crate::core::ssh::{valid_host, valid_user};
use crate::core::starter::Starter;

const GB: u64 = 1024 * 1024 * 1024;

/// The Ubuntu versions that can be made: LTS only, newest first.
pub const UBUNTU: [&str; 2] = ["26.04", "24.04"];

pub fn image_url(version: &str) -> String {
    format!("https://cloud-images.ubuntu.com/releases/{version}/release/ubuntu-{version}-server-cloudimg-amd64.img")
}

/// The name of the image on the Proxmox server. (It is a qcow2 file, and Proxmox goes by the ending.)
pub fn image_file(version: &str) -> String {
    format!("crawlspace-ubuntu-{version}.qcow2")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Storage {
    pub name: String,
    pub free: u64,
    /// It keeps disks as files. They are made as qcow2, because a raw file can't have snapshots.
    pub files: bool,
}

/// Where a machine is plugged in: a bridge of the node, with a VLAN or without one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Network {
    pub bridge: String,
    pub vlan: Option<u16>,
}

impl Network {
    pub fn label(&self) -> String {
        match self.vlan {
            Some(v) => format!("{}, VLAN {v}", self.bridge),
            None => self.bridge.clone(),
        }
    }

    /// From a line such as "virtio=BC:24:11:00:00:01,bridge=vmbr0,tag=2".
    pub fn of(net: &str) -> Option<Network> {
        let part = |k: &str| net.split(',').find_map(|p| p.split_once('=').filter(|(a, _)| *a == k).map(|(_, v)| v));
        Some(Network { bridge: part("bridge")?.into(), vlan: part("tag").and_then(|t| t.parse().ok()) })
    }
}

/// One Proxmox node that can take a new machine.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Place {
    /// The id of its connection.
    pub host: String,
    pub label: String,
    pub node: String,
    pub cpus: u32,
    pub memory: u64,
    pub memory_free: u64,
    /// For the disks of machines; the one with the most room first.
    pub storages: Vec<Storage>,
    /// The one most machines use first.
    pub networks: Vec<Network>,
    /// The address of the node itself in the first of these.
    pub own: Option<std::net::Ipv4Addr>,
    /// Where a downloaded system image can go, the first choice first; none until the user allows
    /// it on a storage.
    pub image_storages: Vec<String>,
    /// Installers on the server, as "storage:iso/file".
    pub isos: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum System {
    /// The version, such as "26.04".
    Ubuntu(String),
    /// An installer that is on the server.
    Iso(String),
}

impl System {
    pub fn label(&self) -> String {
        match self {
            System::Ubuntu(v) => format!("Ubuntu {v} LTS"),
            System::Iso(volume) => volume.rsplit('/').next().unwrap_or(volume).to_string(),
        }
    }

    /// An installer of Windows, by the name of its file, and what Proxmox calls that one.
    pub fn windows(&self) -> Option<&'static str> {
        let System::Iso(_) = self else { return None };
        let n = self.label().to_lowercase();
        let other = ["virtio", "winbox"].iter().any(|o| n.contains(o));
        if other || !n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.starts_with("win")) {
            return None;
        }
        let only: String = n.chars().filter(char::is_ascii_alphanumeric).collect();
        let old = ["win10", "windows10", "2016", "2019"].iter().any(|o| only.contains(o));
        Some(if old { "win10" } else { "win11" })
    }
}

impl Place {
    /// Where the image goes for a disk on `disk`: beside it, if that is allowed there.
    pub fn image_storage(&self, disk: &str) -> &str {
        let one = self.image_storages.iter().find(|s| *s == disk).or(self.image_storages.first());
        one.map(String::as_str).unwrap_or_default()
    }

    /// Under this the settings remember the storage picked last on this host.
    pub fn key(&self) -> String {
        format!("{}/{}", self.host, self.node)
    }

    pub fn systems(&self) -> Vec<System> {
        UBUNTU.iter().map(|v| System::Ubuntu(v.to_string())).chain(self.isos.iter().cloned().map(System::Iso)).collect()
    }
}

/// The setup that every new Ubuntu server gets, besides the user and the key.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Setup {
    /// Such as Europe/Amsterdam; empty leaves the server on UTC.
    pub time_zone: String,
    /// As typed: names with spaces between.
    pub packages: String,
    pub security_updates: bool,
}

impl Default for Setup {
    fn default() -> Setup {
        // the zone of this PC
        let time_zone = iana_time_zone::get_timezone().ok().filter(|z| valid_zone(z)).map(|z| zone_now(&z).to_string()).unwrap_or_default();
        Setup { time_zone, packages: "curl htop".into(), security_updates: true }
    }
}

/// The name that a time zone has now. Windows still gives some old ones, such as
/// America/Indianapolis, which Ubuntu only knows with the package tzdata-legacy.
pub fn zone_now(name: &str) -> &str {
    include_str!("zones.txt").lines().filter_map(|l| l.split_once(' ')).find(|(old, _)| old.eq_ignore_ascii_case(name)).map_or(name, |(_, new)| new)
}

impl Setup {
    /// What is wrong with it, for the user.
    pub fn problem(&self) -> Option<&'static str> {
        if !valid_zone(&self.time_zone) {
            Some("The time zone does not look right. Use one like Europe/Amsterdam.")
        } else if !self.packages.split_whitespace().all(valid_package) {
            Some("A package name does not look right. Put spaces between the names.")
        } else {
            None
        }
    }
}

fn valid_zone(z: &str) -> bool {
    !z.starts_with(['/', '-', '.']) && !z.contains("..") && z.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c))
}

fn valid_package(p: &str) -> bool {
    p.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+-.".contains(c))
}

/// A number for a machine, as Proxmox takes it.
pub fn valid_number(typed: &str) -> Option<u32> {
    typed.parse().ok().filter(|n| (100..=999_999_999).contains(n))
}

/// Everything the user picked for one machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub name: String,
    /// The number that the user typed. None: the next free one when it is made.
    pub vmid: Option<u32>,
    pub node: String,
    pub system: System,
    pub storage: String,
    /// See Storage::files.
    pub qcow2: bool,
    pub disk_gb: u32,
    pub memory_gb: u32,
    pub cpus: u32,
    /// The processors it may run on; empty for all.
    pub affinity: Vec<u32>,
    pub network: Network,
    pub mac: String,
    /// For Ubuntu: its name in DNS, where it is reached.
    pub dns: String,
    /// The address that the user reserves for it, or "" when DHCP and DNS do it all by themselves.
    /// Only shown; nothing connects to it.
    pub ip: String,
    /// UniFi gets the reservation and the DNS name from the app.
    pub unifi: bool,
    pub user: String,
    /// The public key of this PC, as one line.
    pub key: String,
    pub setup: Setup,
    /// Mounted at the end.
    pub shares: Vec<Share>,
    /// Installed after that, for Ubuntu.
    pub app: Option<&'static Starter>,
}

impl Plan {
    pub fn is_ubuntu(&self) -> bool {
        matches!(self.system, System::Ubuntu(_))
    }

    /// What the user has to change before it can be made.
    pub fn problem(&self, place: &Place, names: &[String]) -> Option<String> {
        if !valid_name(&self.name) {
            return Some("Type a name of small letters, digits and -, such as photo-server.".into());
        }
        if names.iter().any(|n| n.eq_ignore_ascii_case(&self.name)) {
            return Some(format!("There is a machine called {} already.", self.name));
        }
        if place.networks.is_empty() {
            return Some("This server has no network bridge that Crawlspace may use. Copy the command under Settings > Connections and run it on this host again, once for a whole cluster.".into());
        }
        let Some(storage) = place.storages.iter().find(|s| s.name == self.storage) else {
            return Some("No storage of this server may hold the disks of machines.".into());
        };
        if self.disk_gb as u64 * GB > storage.free {
            return Some(format!("{} has only {} free.", storage.name, crate::core::machines::size(storage.free)));
        }
        if self.system.windows().is_some() && (self.memory_gb < 4 || self.disk_gb < 64) {
            return Some("Windows needs at least 4 GB of memory and a disk of 64 GB.".into());
        }
        if !self.is_ubuntu() {
            return None;
        }
        if place.image_storages.is_empty() {
            return Some("No storage of this server may hold system images yet. On the Proxmox web page open Datacenter > Storage, edit “local” and add Import to its content. Then open this window again.".into());
        }
        if !valid_user(&self.user) || self.user == "root" {
            return Some("Type the user for your servers under Settings > New Machines first.".into());
        }
        if self.key.is_empty() {
            return Some("This PC has no SSH key yet. Create one under Settings > New Machines first.".into());
        }
        if !valid_host(&self.dns) || self.dns == "localhost" || crate::core::settings::is_ip(&self.dns) {
            return Some("Type the name that this machine gets in DNS, such as photo-server.lan.".into());
        }
        if self.ip.is_empty() && self.unifi {
            return Some("The IP address is empty, and UniFi takes no DNS name without one. Type a free address.".into());
        }
        if !self.ip.is_empty() && !self.ip.parse::<std::net::Ipv4Addr>().is_ok_and(|i| i.is_private()) {
            return Some("The IP address does not look right. Leave it empty if your network gives out addresses and DNS names by itself.".into());
        }
        for (i, s) in self.shares.iter().enumerate() {
            if let Some(p) = s.problem() {
                return Some(p.into());
            }
            if self.shares[..i].iter().any(|o| o.name == s.name) {
                return Some(format!("Two of the shares are called {}. Pick one of them.", s.name));
            }
        }
        self.setup.problem().map(|p| format!("{p} It is under Settings > New Machines."))
    }

    pub fn steps(&self) -> Vec<Step> {
        use Step::*;
        let all = if self.is_ubuntu() { vec![Download, Reserve, Make, Size, Affinity, Name, Start, Wait, SetUp, Shares, App] } else { vec![Make, Affinity, Start] };
        all.into_iter().filter(|s| (*s != Affinity || !self.affinity.is_empty()) && (*s != Shares || !self.shares.is_empty()) && (*s != App || self.app.is_some()) && (*s != Name || !self.ip.is_empty()) && (*s != Reserve || self.unifi && !self.ip.is_empty())).collect()
    }

    /// The machine as Proxmox takes it. `image` is the volume of the system image, for Ubuntu.
    pub fn config(&self, vmid: u32, image: Option<&str>) -> Vec<(&'static str, String)> {
        let storage = &self.storage;
        let windows = self.system.windows();
        let mut c = vec![
            ("vmid", vmid.to_string()),
            ("name", self.name.clone()),
            ("ostype", windows.unwrap_or("l26").into()),
            ("cores", self.cpus.to_string()),
            ("cpu", "x86-64-v2-AES".into()),
            ("memory", (self.memory_gb * 1024).to_string()),
            ("scsihw", "virtio-scsi-single".into()),
            // a server comes back by itself after a power cut
            ("onboot", "1".into()),
        ];
        // (Windows brings no agent, and Proxmox would wait for it at each shutdown. Nor does it know
        // the card and the disk that Linux gets: with these its installer finds both)
        if windows.is_none() {
            c.push(("agent", "enabled=1".into()));
        }
        let mut net = format!("{}={},bridge={}", if windows.is_some() { "e1000e" } else { "virtio" }, self.mac, self.network.bridge);
        if let Some(v) = self.network.vlan {
            net += &format!(",tag={v}");
        }
        c.push(("net0", net));
        let format = if self.qcow2 { ",format=qcow2" } else { "" };
        match (&self.system, image) {
            (System::Ubuntu(_), Some(image)) => c.extend([
                ("scsi0", format!("{storage}:0,import-from={image}{format},discard=on,iothread=1")),
                ("ide2", format!("{storage}:cloudinit")),
                ("boot", "order=scsi0".into()),
                // (Ubuntu's image writes to it while it starts)
                ("serial0", "socket".into()),
                ("ipconfig0", "ip=dhcp".into()),
                ("ciuser", self.user.clone()),
                // Proxmox wants this one encoded a second time
                ("sshkeys", encoded(&self.key)),
            ]),
            (System::Iso(iso), _) if windows.is_some() => c.extend([
                // what Windows 11 asks for
                ("machine", "q35".into()),
                ("bios", "ovmf".into()),
                ("efidisk0", format!("{storage}:1,efitype=4m,pre-enrolled-keys=1{format}")),
                ("tpmstate0", format!("{storage}:1,version=v2.0")),
                ("sata0", format!("{storage}:{}{format},discard=on,ssd=1", self.disk_gb)),
                ("ide2", format!("{iso},media=cdrom")),
                ("boot", "order=sata0;ide2".into()),
            ]),
            (System::Iso(iso), _) => c.extend([
                ("scsi0", format!("{storage}:{}{format},discard=on,iothread=1", self.disk_gb)),
                ("ide2", format!("{iso},media=cdrom")),
                ("boot", "order=scsi0;ide2".into()),
            ]),
            (System::Ubuntu(_), None) => unreachable!("no image"),
        }
        c
    }
}

fn encoded(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// A name that Proxmox, Ubuntu and SSH all take.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 63 && !n.starts_with('-') && !n.ends_with('-') && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// [4, 5, 6, 7, 9] as "4-7,9".
pub fn ranges(cpus: &[u32]) -> String {
    let mut v = cpus.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<(u32, u32)> = vec![];
    for c in v {
        match out.last_mut() {
            Some((_, end)) if *end + 1 == c => *end = c,
            _ => out.push((c, c)),
        }
    }
    out.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(",")
}

/// A MAC address with the prefix of Proxmox.
pub fn mac_of(random: [u8; 3]) -> String {
    format!("BC:24:11:{:02X}:{:02X}:{:02X}", random[0], random[1], random[2])
}

/// In the order in which they are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Download,
    /// Adds it to UniFi.
    Reserve,
    Make,
    Size,
    Affinity,
    /// Waits until the user has made the reservation and the record.
    Name,
    Start,
    Wait,
    SetUp,
    Shares,
    App,
}

impl Step {
    pub fn title(self, p: &Plan) -> String {
        match self {
            Step::Download => format!("Get {}", p.system.label()),
            Step::Reserve => format!("Reserve {} in UniFi", p.ip),
            Step::Make => "Make the machine".into(),
            Step::Size => format!("Make its disk {} GB", p.disk_gb),
            Step::Affinity => format!("Keep it on processors {}", ranges(&p.affinity)),
            Step::Name => format!("Wait until DNS knows {}", p.dns),
            Step::Start => "Start it".into(),
            Step::Wait => format!("Wait for {}", p.dns),
            Step::SetUp => "Do the standard setup".into(),
            Step::Shares => format!("Mount {}", p.shares.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")),
            Step::App => format!("Install {}", p.app.map_or("", |a| a.title())),
        }
    }

    /// What to know while it lasts.
    pub fn hint(self) -> &'static str {
        match self {
            Step::Download => "The server downloads it from ubuntu.com once and keeps it",
            Step::Name => "This can take a moment after the record was made",
            Step::Wait => "Its first start takes a minute or two",
            Step::SetUp => "Ubuntu installs its updates first, which can take several minutes",
            Step::App => "It downloads it and waits until it runs",
            _ => "",
        }
    }
}

/// Exit codes of the setup script that mean something.
pub const WRONG_MACHINE: i32 = 90;
pub const NO_PACKAGES: i32 = 91;

/// The updates may have brought a new kernel.
pub const RESTART: &str = "if [ -e /var/run/reboot-required ]; then systemd-run --quiet --on-active=2 systemctl reboot; fi\n";

/// What runs as root on a new Ubuntu server, over SSH.
pub fn setup_script(p: &Plan) -> String {
    let s = &p.setup;
    let zone = if s.time_zone.is_empty() { String::new() } else { format!("timedatectl set-timezone {}\n", zone_now(&s.time_zone)) };
    let packages = ["qemu-guest-agent", "nfs-common", "unattended-upgrades"].into_iter().chain(s.packages.split_whitespace()).collect::<Vec<_>>().join(" ");
    let on = s.security_updates as u8;
    // (the shares are mounted first)
    let restart = if p.shares.is_empty() && p.app.is_none() { RESTART } else { "" };
    format!(
        r#"set -u
{{ # (read whole before it runs, so that no program in it takes the rest as its input)
# only the machine that was just made
grep -qixF {mac} /sys/class/net/*/address || exit {WRONG_MACHINE}
cloud-init status --wait >/dev/null
export DEBIAN_FRONTEND=noninteractive
{zone}apt="apt-get -q -y -o DPkg::Lock::Timeout=900"
$apt update >&2 && $apt install {packages} >&2 || exit {NO_PACKAGES}
printf 'APT::Periodic::Update-Package-Lists "{on}";\nAPT::Periodic::Unattended-Upgrade "{on}";\n' > /etc/apt/apt.conf.d/20auto-upgrades
systemctl start qemu-guest-agent
{restart}exit 0
}} </dev/null
"#,
        mac = p.mac.to_lowercase(),
    )
}

/// What the demo offers.
pub fn demo_places() -> Vec<Place> {
    let place = |host: &str, label: &str, cpus, memory: u64, used: u64, free: u64| Place {
        host: host.into(),
        label: label.into(),
        node: "pve".into(),
        cpus,
        memory: memory * GB,
        memory_free: (memory - used) * GB,
        storages: vec![Storage { name: "local-zfs".into(), free: free * GB, files: false }],
        networks: vec![Network { bridge: "vmbr0".into(), vlan: None }],
        own: None,
        image_storages: vec!["local".into()],
        isos: vec!["local:iso/debian-13-netinst.iso".into(), "local:iso/Win11_25H2_English_x64.iso".into()],
    };
    vec![place("attic", "Attic", 16, 64, 18, 1533), place("basement", "Basement", 8, 32, 9, 780)]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn plan() -> Plan {
        Plan {
            name: "photo-server".into(),
            vmid: None,
            node: "pve".into(),
            system: System::Ubuntu("26.04".into()),
            storage: "local-zfs".into(),
            qcow2: false,
            disk_gb: 60,
            memory_gb: 8,
            cpus: 4,
            affinity: vec![7, 4, 5, 6],
            network: Network { bridge: "vmbr0".into(), vlan: Some(2) },
            mac: "BC:24:11:5E:0A:73".into(),
            dns: "photo-server.home.arpa".into(),
            ip: "192.168.1.23".into(),
            unifi: false,
            user: "alex".into(),
            key: "ssh-ed25519 AAAA+/= crawlspace".into(),
            setup: Setup { time_zone: "Europe/Amsterdam".into(), ..Default::default() },
            shares: vec![],
            app: None,
        }
    }

    #[test]
    fn windows_gets_what_it_asks_for() {
        let of = |f: &str| System::Iso(format!("local:iso/{f}")).windows();
        assert_eq!(["Win11_25H2_English_x64.iso", "windows-11.iso", "Windows_10.iso", "SERVER_2025_windows.iso"].map(of), [Some("win11"), Some("win11"), Some("win10"), Some("win11")]);
        assert_eq!(["virtio-win-0.1.285.iso", "debian-13-netinst.iso", "twins.iso", "darwin.iso"].map(of), [None; 4]);
        let p = Plan { system: System::Iso("local:iso/Win11.iso".into()), storage: "local-zfs".into(), disk_gb: 64, ..plan() };
        let c: std::collections::HashMap<_, _> = p.config(105, None).into_iter().collect();
        assert_eq!((c["bios"].as_str(), c["ostype"].as_str(), c["sata0"].as_str(), c.get("agent")), ("ovmf", "win11", "local-zfs:64,discard=on,ssd=1", None));
        assert!(c["tpmstate0"].contains("v2.0") && c["net0"].starts_with("e1000e="));
        let place = &demo_places()[0];
        assert!(Plan { disk_gb: 32, ..p }.problem(place, &[]).unwrap().contains("64 GB"));
    }

    #[test]
    fn shares_come_last_and_the_restart_after_them() {
        assert!(!plan().steps().contains(&Step::Shares) && setup_script(&plan()).contains("reboot-required"));
        let s = Share { server: "nas.lan".into(), path: "/mnt/tank/videos".into(), name: "videos".into(), read_only: true };
        let mut p = Plan { shares: vec![s.clone()], ..plan() };
        assert_eq!(p.steps().last(), Some(&Step::Shares));
        assert!(!setup_script(&p).contains("reboot-required"));
        let place = demo_places().remove(0);
        p.storage = place.storages[0].name.clone();
        assert_eq!(p.problem(&place, &[]), None);
        p.shares.push(Share { path: "/mnt/tank/other".into(), ..s });
        assert!(p.problem(&place, &[]).unwrap().contains("called videos"));
    }

    #[test]
    fn numbers() {
        assert_eq!(["100", "999999999"].map(valid_number), [Some(100), Some(999_999_999)]);
        for bad in ["99", "1000000000", "", "1a", "-5"] {
            assert_eq!(valid_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_whole_plan_has_no_problem() {
        let place = &demo_places()[0];
        assert_eq!(plan().problem(place, &["files".into()]), None);
        let bad = |change: fn(&mut Plan)| {
            let mut p = plan();
            change(&mut p);
            p.problem(place, &["files".into()]).unwrap()
        };
        assert!(bad(|p| p.name = "Photo Server".into()).contains("small letters"));
        assert!(bad(|p| p.name = "files".into()).contains("already"));
        assert!(bad(|p| p.disk_gb = 4000).contains("1.5 TB free"));
        let u = Plan { unifi: true, ip: String::new(), ..plan() };
        assert!(u.problem(place, &[]).unwrap().contains("UniFi"));
        for dns in ["192.168.1", "192.168.1.23", "-oX", "", "localhost"] {
            assert!(Plan { dns: dns.into(), ..plan() }.problem(place, &[]).unwrap().contains("in DNS"), "{dns}");
        }
        assert!(bad(|p| p.ip = "8.8.8.8".into()).contains("IP address"));
        let by_itself = Plan { ip: String::new(), ..plan() };
        assert_eq!(by_itself.problem(place, &[]), None);
        assert!(plan().steps().contains(&Step::Name) && !by_itself.steps().contains(&Step::Name));
        assert!(bad(|p| p.user = "root".into()).contains("user"));
        assert!(bad(|p| p.key.clear()).contains("SSH key"));
        assert!(bad(|p| p.setup.packages = "curl; reboot".into()).contains("package"));
        assert!(bad(|p| p.setup.time_zone = "$(reboot)".into()).contains("time zone"));
        let none = Place { image_storages: vec![], ..place.clone() };
        assert!(plan().problem(&none, &[]).unwrap().contains("Import"));
        // an installer needs none of what only Ubuntu needs
        let iso = Plan { system: System::Iso("local:iso/x.iso".into()), dns: String::new(), key: String::new(), ..plan() };
        assert_eq!(iso.problem(&none, &[]), None);
    }

    #[test]
    fn what_proxmox_is_asked() {
        let c = plan().config(104, Some("local:import/crawlspace-ubuntu-26.04.qcow2"));
        let get = |k: &str| c.iter().find(|(a, _)| *a == k).map(|(_, v)| v.as_str());
        assert_eq!(get("scsi0"), Some("local-zfs:0,import-from=local:import/crawlspace-ubuntu-26.04.qcow2,discard=on,iothread=1"));
        assert_eq!(get("net0"), Some("virtio=BC:24:11:5E:0A:73,bridge=vmbr0,tag=2"));
        assert_eq!(get("memory"), Some("8192"));
        assert_eq!(get("sshkeys"), Some("ssh-ed25519%20AAAA%2B%2F%3D%20crawlspace"));
        // a disk that is a file can have snapshots only as qcow2
        let c = Plan { storage: "ssd".into(), qcow2: true, ..plan() }.config(104, Some("ssd:import/x.qcow2"));
        assert!(c.contains(&("scsi0", "ssd:0,import-from=ssd:import/x.qcow2,format=qcow2,discard=on,iothread=1".into())));
        let place = Place { image_storages: vec!["local".into(), "ssd".into()], ..demo_places().remove(0) };
        assert_eq!((place.image_storage("ssd"), place.image_storage("tank")), ("ssd", "local"));
        // only root may set this one, so it is not asked for here
        assert_eq!(get("affinity"), None);
        let iso = Plan { system: System::Iso("local:iso/x.iso".into()), ..plan() }.config(104, None);
        assert!(iso.contains(&("scsi0", "local-zfs:60,discard=on,iothread=1".into())) && iso.contains(&("boot", "order=scsi0;ide2".into())));
        assert!(!iso.iter().any(|(k, _)| *k == "ciuser"));
    }

    #[test]
    fn steps_that_apply() {
        assert_eq!(plan().steps().len(), 8);
        let iso = Plan { system: System::Iso("local:iso/x.iso".into()), affinity: vec![], ..plan() };
        assert_eq!(iso.steps(), [Step::Make, Step::Start]);
        assert_eq!(Step::Affinity.title(&plan()), "Keep it on processors 4-7");
    }

    #[test]
    fn small_things() {
        assert_eq!(ranges(&[9, 0, 4, 5, 6, 5]), "0,4-6,9");
        assert_eq!(mac_of([1, 0xab, 0]), "BC:24:11:01:AB:00");
        assert_eq!(Network::of("virtio=BC:24:11:00:00:01,bridge=vmbr1,firewall=1,tag=20"), Some(Network { bridge: "vmbr1".into(), vlan: Some(20) }));
        assert_eq!(Network::of("virtio=BC:24:11:00:00:01"), None);
        assert!(valid_name("a1-b") && !valid_name("a_b") && !valid_name("-a") && !valid_name(""));
    }

    #[test]
    fn the_setup_script_is_good_bash() {
        let s = setup_script(&plan());
        assert!(s.contains("grep -qixF bc:24:11:5e:0a:73") && s.contains("set-timezone Europe/Amsterdam\napt=") && s.contains("nfs-common unattended-upgrades curl htop"));
        if cfg!(target_os = "linux") {
            assert!(std::process::Command::new("bash").args(["-n", "-c", &s]).status().unwrap().success());
        }
    }
}
