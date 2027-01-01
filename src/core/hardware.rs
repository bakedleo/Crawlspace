//! What a virtual machine is made of: its processors, memory and disks, its snapshots and backups.
//! And how it gets another number, which Proxmox has no button for.

use super::machines::size;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// The Secure Boot certificates of Microsoft in a machine. The old ones end in 2026.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Certificates {
    /// It starts without Secure Boot.
    #[default]
    None,
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Disk {
    /// Such as "scsi0".
    pub slot: String,
    pub storage: String,
    pub size: u64,
    /// The whole line of its setting.
    pub line: String,
}

/// The settings of a machine, as Proxmox has them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hardware {
    pub raw: BTreeMap<String, String>,
    pub cpus: u32,
    /// In MB.
    pub memory: u64,
    /// Such as "0-5", or "" for all.
    pub affinity: String,
    pub onboot: bool,
    pub disks: Vec<Disk>,
    pub certificates: Certificates,
    pub windows: bool,
}

/// "64G" in bytes.
fn bytes(t: &str) -> Option<u64> {
    let unit = match t.chars().last()? {
        'K' => 10,
        'M' => 20,
        'G' => 30,
        'T' => 40,
        c if c.is_ascii_digit() => return t.parse().ok(),
        _ => return None,
    };
    t[..t.len() - 1].parse::<f64>().ok().map(|n| (n * (1u64 << unit) as f64) as u64)
}

fn slot(key: &str, kinds: &[&str]) -> bool {
    kinds.iter().any(|p| key.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
}

fn option<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split(',').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
}

/// The volume at the beginning of the line of a disk.
fn volume(line: &str) -> &str {
    let first = line.split(',').next().unwrap_or_default();
    first.strip_prefix("file=").unwrap_or(first)
}

fn is_cloudinit(line: &str) -> bool {
    volume(line).contains("cloudinit")
}

fn is_disc(line: &str) -> bool {
    option(line, "media") == Some("cdrom") || is_cloudinit(line)
}

const DISKS: [&str; 4] = ["scsi", "virtio", "sata", "ide"];

impl Hardware {
    pub fn read(config: &HashMap<String, Value>) -> Hardware {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), String::from);
        let raw: BTreeMap<String, String> = config.iter().map(|(k, v)| (k.clone(), text(v))).collect();
        let number = |k: &str| raw.get(k).and_then(|v| v.parse::<u64>().ok());
        let mut disks: Vec<Disk> = raw
            .iter()
            .filter(|(k, v)| slot(k, &DISKS) && !is_disc(v) && v.as_str() != "none")
            .map(|(k, v)| Disk { slot: k.clone(), storage: volume(v).split(':').next().unwrap_or_default().into(), size: option(v, "size").and_then(bytes).unwrap_or(0), line: v.clone() })
            .collect();
        // (the one that it starts from comes first)
        let order = raw.get("boot").and_then(|b| b.split("order=").nth(1)).unwrap_or_default().to_string();
        let place = |s: &str| order.split(';').position(|o| o == s).unwrap_or(99);
        disks.sort_by_key(|d| (place(&d.slot), d.slot.trim_end_matches(|c: char| c.is_ascii_digit()).to_string(), d.slot.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u32>().unwrap_or(0)));
        let efi = raw.get("efidisk0").filter(|_| raw.get("bios").is_some_and(|b| b == "ovmf"));
        Hardware {
            cpus: (number("sockets").unwrap_or(1) * number("cores").unwrap_or(1)).max(1) as u32,
            // (newer ones write it as "current=8192")
            memory: raw.get("memory").and_then(|m| option(m, "current").unwrap_or(m).parse().ok()).unwrap_or(512),
            affinity: raw.get("affinity").cloned().unwrap_or_default(),
            onboot: raw.get("onboot").is_some_and(|o| o == "1"),
            certificates: match efi {
                Some(e) if option(e, "ms-cert") == Some("2023k") => Certificates::New,
                Some(e) if option(e, "pre-enrolled-keys") == Some("1") => Certificates::Old,
                _ => Certificates::None,
            },
            windows: raw.get("ostype").is_some_and(|o| o.starts_with('w')),
            disks,
            raw,
        }
    }

    /// The line on the page of the machine.
    pub fn about(&self) -> String {
        let all: u64 = self.disks.iter().map(|d| d.size).sum();
        let n = self.disks.len();
        let disks = match n {
            0 => "no disk".to_string(),
            1 => format!("{} disk", size(all)),
            _ => format!("{n} disks with {}", size(all)),
        };
        format!("{}, {} memory, {disks}", processors(self.cpus), size(self.memory << 20))
    }

    /// The line for the start disk of EFI after it got the new certificates.
    pub fn with_new_certificates(&self) -> Option<String> {
        let line = self.raw.get("efidisk0")?;
        let rest: Vec<&str> = line.split(',').filter(|p| !p.starts_with("ms-cert=")).collect();
        Some(format!("{},ms-cert=2023k", rest.join(",")))
    }

    /// The settings that change. What counts only from the next restart is the same for all.
    pub fn changes(&self, w: &Wish) -> Vec<(&'static str, String)> {
        let mut all = vec![];
        if w.cpus != self.cpus {
            all.extend([("sockets", "1".to_string()), ("cores", w.cpus.to_string())]);
        }
        if w.memory != self.memory {
            all.push(("memory", w.memory.to_string()));
            // (the least that it is left with can't be more than the most)
            if self.raw.get("balloon").and_then(|b| b.parse::<u64>().ok()).is_some_and(|b| b > w.memory) {
                all.push(("balloon", w.memory.to_string()));
            }
        }
        if w.onboot != self.onboot {
            all.push(("onboot", (w.onboot as u8).to_string()));
        }
        all
    }
}

/// What the user picked on the page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Wish {
    pub cpus: u32,
    pub memory: u64,
    pub affinity: String,
    pub onboot: bool,
}

impl Wish {
    pub fn of(h: &Hardware) -> Wish {
        Wish { cpus: h.cpus, memory: h.memory, affinity: h.affinity.clone(), onboot: h.onboot }
    }
}

pub fn processors(n: u32) -> String {
    if n == 1 { "1 processor".into() } else { format!("{n} processors") }
}

/// "0-5, 8" as the processors 0 to 5 and 8. None: it does not make sense on a host with so many.
pub fn affinity(typed: &str, cpus: u32) -> Option<Vec<u32>> {
    let mut out = vec![];
    for part in typed.split([',', ' ', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        if a > b || b >= cpus.max(1) {
            return None;
        }
        out.extend(a..=b);
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

/// Amounts to pick from, in GB, with the one that it has. Nothing above `most`.
pub fn amounts(now: u64, most: u64, all: &[u64]) -> Vec<u64> {
    let mut out: Vec<u64> = all.iter().copied().filter(|n| *n <= most).chain([now]).collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub const MEMORY: [u64; 15] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 256];
pub const SIZES: [u64; 17] = [16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 2048, 4096, 8192, 16384];

// ---------------------------------------------------------------- snapshots and backups

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub name: String,
    pub at: i64,
    pub text: String,
}

/// The newest first. Proxmox adds one called "current", which is how it is now.
pub fn snapshots(all: &[Value]) -> Vec<Snapshot> {
    let mut out: Vec<Snapshot> = all
        .iter()
        .filter(|s| s["name"] != "current")
        .filter_map(|s| Some(Snapshot { name: s["name"].as_str()?.into(), at: s["snaptime"].as_i64().unwrap_or(0), text: s["description"].as_str().unwrap_or_default().trim().into() }))
        .collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.at));
    out
}

impl Snapshot {
    pub fn title(&self) -> String {
        match &self.name {
            n if n.starts_with("crawlspace-release-") => "Before the Upgrade".into(),
            n if n.starts_with("crawlspace-") => "Before Updates".into(),
            n => n.clone(),
        }
    }

    pub fn is_ours(&self) -> bool {
        self.name.starts_with("crawlspace-")
    }

    pub fn stays(&self) -> &'static str {
        match &self.name {
            n if n.starts_with("crawlspace-release-") => "Goes after 30 days",
            n if n.starts_with("crawlspace-") => "Goes after 7 days",
            _ => "Stays until you delete it",
        }
    }
}

/// A name for a snapshot, as Proxmox takes it: from what the user typed.
pub fn snapshot_name(typed: &str) -> Option<String> {
    let t: String = typed.trim().chars().map(|c| if c == ' ' { '-' } else { c }).collect();
    let good = t.len() >= 2 && t.len() <= 40 && t.starts_with(|c: char| c.is_ascii_alphabetic()) && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    (good && t != "current" && t != "pending" && !t.starts_with("crawlspace-")).then_some(t)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Backup {
    /// storage:backup/…
    pub id: String,
    pub at: i64,
    pub size: u64,
    pub protected: bool,
}

pub fn backups(all: &[Value], vmid: u32) -> Vec<Backup> {
    let mut out: Vec<Backup> = all
        .iter()
        .filter(|b| b["vmid"].as_u64().or_else(|| b["vmid"].as_str()?.parse().ok()) == Some(vmid as u64) && b["subtype"].as_str().is_none_or(|s| s == "qemu"))
        .filter_map(|b| Some(Backup { id: b["volid"].as_str()?.into(), at: b["ctime"].as_i64().unwrap_or(0), size: b["size"].as_u64().unwrap_or(0), protected: b["protected"].as_u64() == Some(1) || b["protected"] == true }))
        .collect();
    out.sort_by_key(|b| std::cmp::Reverse(b.at));
    out
}

/// The nightly backup of a machine that Crawlspace set up, by its id in Proxmox.
pub fn nightly_id(vmid: u32) -> String {
    format!("crawlspace-{vmid}")
}

/// How many nights are kept.
pub const NIGHTS: u32 = 30;

/// For how many days a job of Proxmox keeps its backups: it is written as a text or as an object.
pub fn kept_days(job: &Value) -> Option<u32> {
    let p = &job["prune-backups"];
    let of = |v: &Value| v.as_u64().map(|n| n as u32).or_else(|| v.as_str()?.parse().ok());
    of(&p["keep-daily"]).or_else(|| p.as_str()?.split(',').find_map(|k| k.trim().strip_prefix("keep-daily=")?.parse().ok()))
}

// ---------------------------------------------------------------- another number

/// Another number for a machine: what the new one is made with, and what is handed over to it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Renumber {
    /// The settings that it is made with.
    pub make: Vec<(String, String)>,
    /// The slots of its disks, in this order. Nothing is copied.
    pub disks: Vec<String>,
    /// Set after the disks are there: the drive for cloud-init, and the order to start from.
    pub after: Vec<(String, String)>,
    pub affinity: String,
}

impl Hardware {
    /// How a machine gets another number, or why it can't.
    pub fn renumber(&self) -> Result<Renumber, String> {
        let no = |what: &str| Err(format!("It {what}, which only root may set up. Change its number with a backup and a restore on the Proxmox web page."));
        let mut r = Renumber { affinity: self.affinity.clone(), ..Default::default() };
        for (k, v) in &self.raw {
            match k.as_str() {
                // (these belong to the list of Proxmox, not to the machine)
                "digest" | "meta" | "parent" | "snapshots" | "pending" | "snaptime" | "vmid" | "affinity" => {}
                "lock" => return Err("Proxmox is working on it now. Try again when that is done.".into()),
                "protection" if v == "1" => return Err("It is protected in Proxmox. Turn that off first, under Options on its web page.".into()),
                "template" if v == "1" => return Err("It is a template.".into()),
                "cipassword" => return Err("It has a password for cloud-init that Proxmox does not tell, so it can't come along. Remove it on the Proxmox web page first.".into()),
                "args" => return no("is started with options of its own"),
                "hookscript" => return no("has a script of its own on the host"),
                k if slot(k, &["hostpci"]) && !v.contains("mapping=") => return no("uses a device of its host"),
                k if slot(k, &["usb"]) && !v.contains("mapping=") && !v.starts_with("spice") => return no("uses a USB device of its host"),
                k if slot(k, &["parallel"]) || slot(k, &["serial"]) && v != "socket" => return no("uses a port of its host"),
                "boot" => r.after.push((k.into(), v.clone())),
                "efidisk0" | "tpmstate0" => r.disks.push(k.into()),
                k if slot(k, &["unused"]) => r.disks.push(k.into()),
                k if slot(k, &DISKS) && is_cloudinit(v) => r.after.insert(0, (k.into(), format!("{}:cloudinit", volume(v).split(':').next().unwrap_or_default()))),
                k if slot(k, &DISKS) && !is_disc(v) && v != "none" => r.disks.push(k.into()),
                _ => r.make.push((k.into(), v.clone())),
            }
        }
        Ok(r)
    }
}

/// The settings of a disk that did not come along with it: its line on the new machine, as it
/// should be. None: it is right already.
pub fn same_options(before: &str, now: &str) -> Option<String> {
    let rest = |l: &str| {
        let mut all: Vec<String> = l.split(',').skip(1).filter(|p| !p.starts_with("size=")).map(String::from).collect();
        all.sort();
        all
    };
    let wanted = rest(before);
    (wanted != rest(now)).then(|| format!("{}{}", volume(now), wanted.iter().map(|o| format!(",{o}")).collect::<String>()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn config() -> HashMap<String, Value> {
        serde_json::from_value(json!({
            "name": "files", "cores": 4, "sockets": 1, "memory": "8192", "balloon": 4096, "onboot": 1, "ostype": "win11", "bios": "ovmf", "digest": "x", "meta": "creation-qemu=9",
            "scsi1": "data:vm-101-disk-2,size=1T", "scsi0": "local-lvm:vm-101-disk-0,discard=on,iothread=1,size=64G", "ide2": "local-lvm:vm-101-cloudinit,media=cdrom", "ide0": "local:iso/x.iso,media=cdrom,size=3M",
            "efidisk0": "local-lvm:vm-101-disk-1,efitype=4m,pre-enrolled-keys=1,size=4M", "boot": "order=scsi1;scsi0", "net0": "virtio=BC:24:11:00:00:01,bridge=vmbr0", "affinity": "0-5", "serial0": "socket", "smbios1": "uuid=1"
        }))
        .unwrap()
    }

    #[test]
    fn reads_the_settings() {
        let h = Hardware::read(&config());
        assert_eq!((h.cpus, h.memory, h.affinity.as_str(), h.onboot, h.windows), (4, 8192, "0-5", true, true));
        assert_eq!(h.disks.iter().map(|d| (d.slot.as_str(), d.storage.as_str(), d.size >> 30)).collect::<Vec<_>>(), [("scsi1", "data", 1024), ("scsi0", "local-lvm", 64)]);
        assert_eq!(h.about(), "4 processors, 8 GB memory, 2 disks with 1.1 TB");
        assert_eq!(h.certificates, Certificates::Old);
        let mut c = config();
        c.insert("efidisk0".into(), json!(h.with_new_certificates().unwrap()));
        assert_eq!(Hardware::read(&c).certificates, Certificates::New);
        c.insert("bios".into(), json!("seabios"));
        assert_eq!(Hardware::read(&c).certificates, Certificates::None);
    }

    #[test]
    fn only_what_changed_is_set() {
        let h = Hardware::read(&config());
        assert!(h.changes(&Wish::of(&h)).is_empty());
        let all = h.changes(&Wish { cpus: 6, memory: 2048, onboot: false, ..Wish::of(&h) });
        assert_eq!(all.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(), ["sockets=1", "cores=6", "memory=2048", "balloon=2048", "onboot=0"]);
        assert_eq!(affinity("0-2, 7", 8), Some(vec![0, 1, 2, 7]));
        assert_eq!((affinity("", 8), affinity("8", 8), affinity("3-1", 8), affinity("a", 8)), (Some(vec![]), None, None, None));
        assert_eq!(amounts(5, 8, &MEMORY), [1, 2, 3, 4, 5, 6, 8]);
    }

    #[test]
    fn another_number_takes_everything_along() {
        let r = Hardware::read(&config()).renumber().unwrap();
        assert_eq!(r.disks, ["efidisk0", "scsi0", "scsi1"]);
        assert_eq!(r.after, [("ide2".to_string(), "local-lvm:cloudinit".to_string()), ("boot".into(), "order=scsi1;scsi0".into())]);
        assert!(r.make.iter().any(|(k, v)| k == "net0" && v.contains("BC:24:11:00:00:01")) && r.make.iter().any(|(k, _)| k == "ide0"));
        assert!(!r.make.iter().any(|(k, _)| ["digest", "meta", "affinity", "scsi0", "ide2"].contains(&k.as_str())));
        for (k, v) in [("hostpci0", "0000:01:00"), ("args", "-x"), ("cipassword", "**********"), ("lock", "backup"), ("protection", "1")] {
            let mut c = config();
            c.insert(k.into(), json!(v));
            assert!(Hardware::read(&c).renumber().is_err(), "{k}");
        }
        assert_eq!(same_options("a:vm-101-disk-0,discard=on,size=64G", "a:vm-110-disk-0,size=64G").as_deref(), Some("a:vm-110-disk-0,discard=on"));
        assert_eq!(same_options("a:x,discard=on,ssd=1,size=64G", "a:y,ssd=1,discard=on"), None);
    }

    #[test]
    fn names_and_lists() {
        assert_eq!(snapshot_name(" before new database "), Some("before-new-database".into()));
        for bad in ["", "1a", "current", "crawlspace-1", "a/b", "x"] {
            assert_eq!(snapshot_name(bad), None, "{bad}");
        }
        let all = snapshots(&[json!({ "name": "current" }), json!({ "name": "mine", "snaptime": 5, "description": "x\n" }), json!({ "name": "crawlspace-9", "snaptime": 9 })]);
        assert_eq!(all.iter().map(Snapshot::title).collect::<Vec<_>>(), ["Before Updates", "mine"]);
        let b = backups(&[json!({ "volid": "b:1", "vmid": 7, "ctime": 1 }), json!({ "volid": "b:2", "vmid": "7", "ctime": 2 }), json!({ "volid": "b:3", "vmid": 8, "ctime": 3 }), json!({ "volid": "b:4", "vmid": 7, "ctime": 4, "subtype": "lxc" })], 7);
        assert_eq!(b.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["b:2", "b:1"]);
    }
}
