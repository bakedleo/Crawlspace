//! Changes what a virtual machine is made of, by the API of Proxmox: processors, memory, disks, its
//! number, its host, its snapshots and its backups.

use crate::core::hardware::{backups, kept_days, nightly_id, same_options, snapshots, Backup, Certificates, Hardware, Snapshot};
use crate::core::machines::Action;
use crate::net::proxmox::{Client, Error};
use reqwest::Method;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// A storage of a host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Store {
    pub name: String,
    pub free: u64,
}

/// Everything that the pages of a machine show, as read at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Look {
    pub hardware: Hardware,
    pub running: bool,
    /// What its host has.
    pub host_cpus: u32,
    pub host_memory: u64,
    pub host_free: u64,
    /// Where its disks can be.
    pub stores: Vec<Store>,
    /// The other hosts that are on, and the storages for disks there.
    pub hosts: Vec<(String, Vec<Store>)>,
    pub snapshots: Vec<Snapshot>,
    /// Where backups can go, and those that are there.
    pub backup_stores: Vec<String>,
    pub backups: Vec<Backup>,
    /// The storage and the time of the nightly backup.
    pub nightly: Option<(String, String)>,
    /// For how many days it is kept.
    pub nightly_days: Option<u32>,
}

type Done = Result<(), String>;

/// What to do with a machine, and what the user is told meanwhile.
pub struct Machine {
    pub client: Arc<Client>,
    pub node: String,
    pub vmid: u32,
}

/// What Proxmox says, for the user.
pub fn told(e: Error) -> String {
    log::warn!("machine: {e}");
    match e {
        Error::NotAllowed => "The token lacks a right. Copy the command under Settings > Connections and run it on this host again, once for a whole cluster.".into(),
        Error::Refused(why) => {
            let line = why.trim().trim_start_matches(|c: char| c.is_ascii_digit()).trim().replace(r"\n", " ");
            let line: String = line.chars().take(260).collect();
            if line.is_empty() { Error::Refused(why).for_people().into() } else { format!("Proxmox says: {line}") }
        }
        _ => e.for_people().into(),
    }
}

/// What ends with a full stop already, as it is.
fn stop(t: &str) -> String {
    let t = t.trim();
    if t.ends_with(['.', '!', '?']) { t.into() } else { format!("{t}.") }
}

impl Client {
    async fn stores(&self, node: &str, kinds: &[&str]) -> Result<Vec<Store>, Error> {
        let all: Vec<Value> = self.ask_now(node, "storage?enabled=1").await?;
        let yes = |v: &Value| v.as_u64() == Some(1) || v == true;
        let mut out: Vec<Store> = all
            .iter()
            .filter(|s| yes(&s["active"]) && s["content"].as_str().is_some_and(|c| c.split(',').any(|c| kinds.contains(&c.trim()))))
            .filter_map(|s| Some(Store { name: s["storage"].as_str()?.into(), free: s["avail"].as_u64().unwrap_or(0) }))
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.free));
        Ok(out)
    }
}

/// (Proxmox 9.2 split "images" into parts; "vm-vol" is the disks)
const IMAGES: [&str; 2] = ["images", "vm-vol"];

impl Machine {
    fn path(&self, end: &str) -> String {
        format!("qemu/{}/{end}", self.vmid)
    }

    async fn ask(&self, method: Method, end: &str, form: &[(&str, String)], limit: u64) -> Done {
        self.client.ask(method, &self.node, &self.path(end), form, limit).await.map_err(told)
    }

    async fn set(&self, form: &[(&str, String)]) -> Done {
        self.ask(Method::PUT, "config", form, 120).await
    }

    async fn raw(&self) -> Result<HashMap<String, Value>, String> {
        self.client.ask_now(&self.node, &self.path("config")).await.map_err(told)
    }

    async fn hardware(&self) -> Result<Hardware, String> {
        Ok(Hardware::read(&self.raw().await?))
    }

    async fn is_running(&self) -> Result<bool, String> {
        let now: Value = self.client.ask_now(&self.node, &self.path("status/current")).await.map_err(told)?;
        Ok(now["status"] != "stopped")
    }

    /// Whether Secure Boot still has the old certificates, and whether it is Windows.
    pub async fn old_certificates(&self) -> Option<(bool, bool)> {
        self.hardware().await.ok().map(|h| (h.certificates == Certificates::Old, h.windows))
    }

    /// Reads all of it. What a host does not tell is left empty.
    pub async fn look(&self, others: &[String]) -> Result<Look, String> {
        let c = &self.client;
        let hardware = self.hardware().await?;
        let host: Value = c.ask_now(&self.node, "status").await.unwrap_or_default();
        let mut look = Look {
            hardware,
            running: self.is_running().await?,
            host_cpus: host["cpuinfo"]["cpus"].as_u64().unwrap_or(0) as u32,
            host_memory: host["memory"]["total"].as_u64().unwrap_or(0),
            host_free: host["memory"]["available"].as_u64().or(host["memory"]["free"].as_u64()).unwrap_or(0),
            stores: c.stores(&self.node, &IMAGES).await.unwrap_or_default(),
            snapshots: snapshots(&c.ask_now::<Vec<Value>>(&self.node, &self.path("snapshot")).await.unwrap_or_default()),
            backup_stores: c.stores(&self.node, &["backup"]).await.unwrap_or_default().into_iter().map(|s| s.name).collect(),
            ..Default::default()
        };
        for o in others.iter().filter(|o| **o != self.node) {
            if let Ok(s) = c.stores(o, &IMAGES).await {
                look.hosts.push((o.clone(), s));
            }
        }
        let mut seen: Vec<Value> = vec![];
        for s in &look.backup_stores {
            seen.extend(c.ask_now::<Vec<Value>>(&self.node, &format!("storage/{s}/content?content=backup&vmid={}", self.vmid)).await.unwrap_or_default());
        }
        look.backups = backups(&seen, self.vmid);
        let jobs: Vec<Value> = c.get("/cluster/backup").await.unwrap_or_default();
        let job = jobs.iter().find(|j| j["id"] == nightly_id(self.vmid).as_str());
        look.nightly_days = job.and_then(kept_days);
        look.nightly = job.map(|j| (j["storage"].as_str().unwrap_or_default().into(), j["schedule"].as_str().unwrap_or_default().into()));
        Ok(look)
    }

    pub async fn change(&self, form: &[(&str, String)]) -> Done {
        if form.is_empty() { Ok(()) } else { self.set(form).await }
    }

    /// Proxmox puts waiting settings in place with this, which a restart from inside does not do.
    pub async fn restart(&self) -> Done {
        self.client.act(&self.node, self.vmid, Action::Restart).await.map_err(told)
    }

    async fn off(&self, say: &(dyn Fn(&str) + Send + Sync)) -> Result<bool, String> {
        if !self.is_running().await? {
            return Ok(false);
        }
        say("Shutting down…");
        self.client.act(&self.node, self.vmid, Action::ShutDown).await.map_err(|e| {
            log::warn!("shutdown: {e}");
            "It did not shut down, so nothing was changed. Shut it down, and then try again.".to_string()
        })?;
        Ok(true)
    }

    async fn on(&self, was: bool, say: &(dyn Fn(&str) + Send + Sync)) -> Done {
        if !was {
            return Ok(());
        }
        say("Starting…");
        self.client.act(&self.node, self.vmid, Action::Start).await.map_err(told)
    }

    /// The disk gets this many GB. It can't be less than before.
    pub async fn grow(&self, disk: &str, gb: u64) -> Done {
        let now = self.hardware().await?.disks.into_iter().find(|d| d.slot == disk).ok_or("The machine has no such disk any more.")?;
        if gb << 30 <= now.size {
            return Err("A disk can only get larger.".into());
        }
        self.ask(Method::PUT, "resize", &[("disk", disk.into()), ("size", format!("{gb}G"))], 600).await
    }

    /// To another storage of its host, while the machine is on. The old copy goes at the end.
    pub async fn move_disk(&self, disk: &str, to: &str) -> Done {
        self.ask(Method::POST, "move_disk", &[("disk", disk.into()), ("storage", to.into()), ("delete", "1".into())], 24 * 3600).await
    }

    /// Microsoft's new certificates for Secure Boot. Proxmox writes them when the setting is made,
    /// and can do that only while the machine is off.
    pub async fn renew_certificates(&self, say: &(dyn Fn(&str) + Send + Sync)) -> Done {
        let h = self.hardware().await?;
        if h.certificates != Certificates::Old {
            return Ok(());
        }
        let was = self.off(say).await?;
        say("Renewing the certificates…");
        let done = match h.with_new_certificates() {
            Some(line) => self.set(&[("efidisk0", line)]).await,
            None => Err("It has no EFI disk.".into()),
        };
        let now = self.hardware().await.map(|h| h.certificates);
        self.on(was, say).await?;
        done?;
        if now == Ok(Certificates::New) { Ok(()) } else { Err("Proxmox did not put the new certificates in. It may need its own updates first.".into()) }
    }

    pub async fn take(&self, name: &str) -> Done {
        self.ask(Method::POST, "snapshot", &[("snapname", name.into()), ("description", "Taken with Crawlspace".into())], 900).await
    }

    pub async fn drop_snapshot(&self, name: &str) -> Done {
        self.ask(Method::DELETE, &format!("snapshot/{name}"), &[], 1800).await
    }

    /// Everything on the machine is as it was then.
    pub async fn go_back(&self, name: &str) -> Done {
        let was = self.is_running().await?;
        let r = self.ask(Method::POST, &format!("snapshot/{name}/rollback"), &[], 1800).await;
        if let Err(why) = &r {
            if why.contains("most recent") || why.contains("more recent") {
                return Err("This storage can only go back to the newest snapshot. Delete the newer ones first.".into());
            }
        }
        r?;
        // (without its memory, the machine is off after that)
        if was && !self.is_running().await? { self.on(true, &|_| {}).await } else { Ok(()) }
    }

    pub async fn back_up(&self, storage: &str) -> Done {
        let form = [("vmid", self.vmid.to_string()), ("storage", storage.to_string()), ("mode", "snapshot".into()), ("compress", "zstd".into()), ("notes-template", "{{guestname}}, by Crawlspace".into())];
        self.client.ask(Method::POST, &self.node, "vzdump", &form, 24 * 3600).await.map_err(told)
    }

    /// The machine becomes what it was in this backup. Its disks of now go.
    pub async fn restore(&self, backup: &str, say: &(dyn Fn(&str) + Send + Sync)) -> Done {
        let was = self.off(say).await?;
        say("Restoring the backup…");
        let form = [("vmid", self.vmid.to_string()), ("archive", backup.to_string()), ("force", "1".into())];
        let done = self.client.ask(Method::POST, &self.node, "qemu", &form, 24 * 3600).await.map_err(told);
        // (after a problem, too: it may still have its old disks)
        let on = self.on(was, say).await;
        done.and(on)
    }

    pub async fn drop_backup(&self, backup: &str) -> Done {
        let Some((storage, _)) = backup.split_once(':') else { return Err("There is no such backup.".into()) };
        let volume: String = backup.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
        self.client.ask(Method::DELETE, &self.node, &format!("storage/{storage}/content/{volume}"), &[], 1800).await.map_err(told)
    }

    /// To another host of the cluster, with its disks. One that is on stays on.
    pub async fn migrate(&self, to: &str, storage: Option<&str>) -> Done {
        let mut form = vec![("target", to.to_string())];
        if self.is_running().await? {
            form.extend([("online", "1".to_string()), ("with-local-disks", "1".into())]);
        }
        if let Some(s) = storage {
            form.push(("targetstorage", s.into()));
        }
        self.ask(Method::POST, "migrate", &form, 24 * 3600).await
    }

    /// Gives the machine another number: a new one with the same settings gets its disks, and the
    /// old one goes once it has nothing any more. Nothing is copied. When a step fails, the old one
    /// gets its disks back. What could not be done but does no harm is given back.
    pub async fn renumber(&self, new: u32, say: &(dyn Fn(&str) + Send + Sync)) -> Result<String, String> {
        let before = self.hardware().await?;
        let plan = before.renumber()?;
        if !self.client.is_free(new).await.map_err(told)? {
            return Err(format!("The number {new} is taken by now."));
        }
        let was = self.off(say).await?;
        let other = Machine { client: self.client.clone(), node: self.node.clone(), vmid: new };
        let back = |why: String| async move {
            let on = self.on(was, say).await;
            Err(format!("{} It keeps its number{}", stop(&why), if on.is_ok() { "." } else { ", and it did not start again by itself." }))
        };
        // (Proxmox hands over no disk that a snapshot uses)
        for s in snapshots(&self.client.ask_now::<Vec<Value>>(&self.node, &self.path("snapshot")).await.map_err(told)?) {
            say("Deleting its snapshots…");
            if let Err(why) = self.drop_snapshot(&s.name).await {
                return back(why).await;
            }
        }
        say(&format!("Making VM {new}…"));
        let mut form: Vec<(&str, String)> = vec![("vmid", new.to_string())];
        form.extend(plan.make.iter().map(|(k, v)| (k.as_str(), if k == "sshkeys" { v.clone() } else { v.clone() })));
        if let Err(why) = self.client.ask(Method::POST, &self.node, "qemu", &form, 600).await.map_err(told) {
            return back(why).await;
        }
        let mut moved: Vec<&String> = vec![];
        let mut problem = None;
        for d in &plan.disks {
            say("Handing its disks over…");
            match self.hand(d, new).await {
                Ok(()) => moved.push(d),
                Err(why) => {
                    problem = Some(why);
                    break;
                }
            }
        }
        if problem.is_none() {
            // (options of a disk, such as discard, count for the machine)
            let now = other.raw().await.unwrap_or_default();
            let mut rest: Vec<(&str, String)> = vec![];
            for d in &plan.disks {
                if let (Some(was), Some(now)) = (before.raw.get(d), now.get(d).and_then(|v| v.as_str())) {
                    rest.extend(same_options(was, now).map(|l| (d.as_str(), l)));
                }
            }
            if let Err(why) = other.change(&rest).await {
                problem = Some(why);
            }
            for (k, v) in &plan.after {
                if problem.is_none() {
                    problem = other.set(&[(k.as_str(), v.clone())]).await.err();
                }
            }
        }
        if let Some(why) = problem {
            say("Putting it back as it was…");
            for d in moved.iter().rev() {
                if let Err(e) = other.hand(d, self.vmid).await {
                    log::error!("disk {d} of {} stays with {new}: {e}", self.vmid);
                    return Err(format!("{} Some of its disks are with VM {new} now, and could not be given back. Nothing is lost: on the Proxmox web page, Reassign Owner gives them back to VM {}.", stop(&why), self.vmid));
                }
            }
            let _ = self.restore_options(&before).await;
            // (it has no disks any more, so nothing but its settings goes)
            if other.hardware().await.is_ok_and(|h| h.disks.is_empty()) {
                let _ = self.client.delete(&self.node, new).await;
            }
            return back(why).await;
        }
        // (only when nothing is left with it that could go along)
        let left = self.hardware().await.ok().filter(|h| h.disks.is_empty() && !h.raw.keys().any(|k| k.starts_with("unused") || k == "efidisk0" || k == "tpmstate0"));
        let mut note = String::new();
        if left.is_none() || self.client.delete(&self.node, self.vmid).await.is_err() {
            note = format!("VM {} is still in Proxmox, without its disks. Delete it there", self.vmid);
        }
        other.on(was, say).await.map_err(|why| format!("It has the number {new} now, but it did not start. {why}"))?;
        Ok(note)
    }

    async fn hand(&self, disk: &str, to: u32) -> Done {
        self.ask(Method::POST, "move_disk", &[("disk", disk.into()), ("target-vmid", to.to_string()), ("target-disk", disk.into())], 600).await
    }

    async fn restore_options(&self, before: &Hardware) -> Done {
        let now = self.raw().await?;
        let rest: Vec<(&str, String)> = before.disks.iter().filter_map(|d| Some((d.slot.as_str(), same_options(&d.line, now.get(&d.slot)?.as_str()?)?))).collect();
        self.change(&rest).await?;
        match before.raw.get("boot") {
            Some(b) => self.set(&[("boot", b.clone())]).await,
            None => Ok(()),
        }
    }
}

/// The demo: what a made-up machine has.
pub fn demo(m: &crate::core::machines::Machine, other: &str) -> Look {
    use serde_json::json;
    let now = chrono::Utc::now().timestamp();
    let night = now - now.rem_euclid(86_400) - 86_400 + 2 * 3600 + 240;
    let gb = m.memory >> 30;
    let mut c: HashMap<String, Value> = serde_json::from_value(json!({
        "name": m.name, "cores": m.cpus, "memory": (gb * 1024).to_string(), "onboot": 1, "bios": "ovmf", "boot": "order=scsi0", "scsi0": format!("local-lvm:vm-{}-disk-0,discard=on,size=64G", m.vmid),
        "efidisk0": format!("local-lvm:vm-{}-disk-1,efitype=4m,pre-enrolled-keys=1,size=4M{}", m.vmid, if ["files", "desk"].contains(&m.name.as_str()) { "" } else { ",ms-cert=2023k" }),
    }))
    .unwrap_or_default();
    if m.name == "media-server" {
        c.insert("affinity".into(), json!("0-5"));
    }
    Look {
        hardware: Hardware::read(&c),
        running: m.running,
        host_cpus: 16,
        host_memory: 64 << 30,
        host_free: 23 << 30,
        stores: vec![Store { name: "data-ssd".into(), free: 2900 << 30 }, Store { name: "local-lvm".into(), free: 310 << 30 }],
        hosts: vec![(other.into(), vec![Store { name: "local-lvm".into(), free: 780 << 30 }])],
        snapshots: vec![Snapshot { name: "crawlspace-20270101-151800".into(), at: now - 6 * 3600, text: String::new() }, Snapshot { name: "before-new-database".into(), at: now - 20 * 86_400, text: String::new() }],
        backup_stores: vec!["backup-server".into()],
        backups: vec![Backup { id: "backup-server:backup/2".into(), at: night, size: 21 << 30, protected: false }, Backup { id: "backup-server:backup/1".into(), at: night - 86_400, size: 21 << 30, protected: false }],
        nightly: Some(("backup-server".into(), "02:30".into())),
        nightly_days: Some(30),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::hardware::tests::config;
    use crate::net::proxmox::tests::server;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// A made-up Proxmox that keeps the settings of its machines and does what it is asked.
    #[derive(Default)]
    struct Box_ {
        machines: BTreeMap<u32, HashMap<String, Value>>,
        running: Vec<u32>,
        snapshots: Vec<String>,
        asked: Vec<String>,
        /// Handing over this disk fails.
        stuck: &'static str,
    }

    fn form(text: &str) -> HashMap<String, String> {
        let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
        reqwest::Url::parse(&format!("http://x/?{body}")).unwrap().query_pairs().into_owned().collect()
    }

    async fn proxmox(now: Arc<Mutex<Box_>>) -> Machine {
        let client = server(move |line, text| {
            let mut b = now.lock().unwrap();
            let ok = |v: Value| (200, json!({ "data": v }).to_string());
            let task = || (200, json!({ "data": "UPID:a:1:2:3:x:1:y:" }).to_string());
            if line.contains("/tasks/") {
                return ok(json!({ "status": "stopped", "exitstatus": "OK" }));
            }
            let (method, path) = line.split_once(' ').unwrap();
            let f = form(text);
            if method != "GET" {
                let mut said: Vec<String> = f.iter().filter(|(k, _)| ["disk", "target-vmid", "efidisk0", "size", "boot", "vmid"].contains(&k.as_str())).map(|(k, v)| format!("{k}={v}")).collect();
                said.sort();
                b.asked.push(format!("{line} {}", said.join(" ")).trim().to_string());
            }
            if let Some(n) = path.strip_prefix("/cluster/nextid?vmid=") {
                return if b.machines.contains_key(&n.parse().unwrap()) { (400, "taken".into()) } else { ok(json!(n)) };
            }
            let rest = path.strip_prefix("/nodes/a/qemu").unwrap_or_default();
            if rest.is_empty() {
                let id = f["vmid"].parse().unwrap();
                b.machines.insert(id, f.into_iter().filter(|(k, _)| k != "vmid").map(|(k, v)| (k, json!(v))).collect());
                return task();
            }
            let (id, what) = rest.trim_start_matches('/').split_once('/').unwrap_or((rest.trim_start_matches('/').split('?').next().unwrap(), ""));
            let id: u32 = id.parse().unwrap();
            match (method, what) {
                ("GET", "config") => ok(json!(b.machines[&id])),
                ("GET", "status/current") => ok(json!({ "status": if b.running.contains(&id) { "running" } else { "stopped" } })),
                ("GET", "snapshot") => ok(json!(b.snapshots.iter().map(|s| json!({ "name": s, "snaptime": 1 })).chain([json!({ "name": "current" })]).collect::<Vec<_>>())),
                ("PUT", "config") => {
                    for (k, v) in f {
                        b.machines.get_mut(&id).unwrap().insert(k, json!(v));
                    }
                    ok(Value::Null)
                }
                ("POST", "status/shutdown") => {
                    b.running.retain(|r| *r != id);
                    task()
                }
                ("POST", "status/start") => {
                    b.running.push(id);
                    task()
                }
                ("POST", "move_disk") => {
                    let disk = f["disk"].clone();
                    if disk == b.stuck && id == 101 {
                        return (500, "can't hand it over".into());
                    }
                    let to: u32 = f["target-vmid"].parse().unwrap();
                    let line = b.machines.get_mut(&id).unwrap().remove(&disk).unwrap();
                    // (Proxmox may forget the options)
                    let line = line.as_str().unwrap().split(',').next().unwrap().replace(&id.to_string(), &to.to_string());
                    b.machines.get_mut(&to).unwrap().insert(disk, json!(line));
                    task()
                }
                ("DELETE", "") => {
                    b.machines.remove(&id);
                    task()
                }
                ("DELETE", _) => {
                    b.snapshots.clear();
                    task()
                }
                other => panic!("{other:?}"),
            }
        })
        .await;
        Machine { client: Arc::new(client), node: "a".into(), vmid: 101 }
    }

    #[tokio::test]
    async fn another_number_without_a_copy() {
        let b = Arc::new(Mutex::new(Box_ { machines: [(101, config())].into(), running: vec![101], snapshots: vec!["mine".into()], ..Default::default() }));
        let m = proxmox(b.clone()).await;
        assert_eq!(m.renumber(110, &|_| {}).await, Ok(String::new()));
        let b = b.lock().unwrap();
        assert_eq!((b.machines.keys().copied().collect::<Vec<_>>(), &b.running[..]), (vec![110], &[110][..]));
        let (new, old) = (&b.machines[&110], config());
        assert_eq!(new["scsi0"], "local-lvm:vm-110-disk-0,discard=on,iothread=1");
        assert_eq!((&new["net0"], &new["boot"], &new["ide2"]), (&old["net0"], &old["boot"], &json!("local-lvm:cloudinit")));
        assert_eq!(b.asked[..2], ["POST /nodes/a/qemu/101/status/shutdown", "DELETE /nodes/a/qemu/101/snapshot/mine"]);
    }

    #[tokio::test]
    async fn a_failure_gives_the_disks_back() {
        let b = Arc::new(Mutex::new(Box_ { machines: [(101, config())].into(), running: vec![101], stuck: "scsi1", ..Default::default() }));
        let m = proxmox(b.clone()).await;
        let why = m.renumber(110, &|_| {}).await.unwrap_err();
        assert!(why.contains("hand it over") && why.ends_with("It keeps its number."), "{why}");
        let b = b.lock().unwrap();
        assert_eq!((b.machines.keys().copied().collect::<Vec<_>>(), &b.running[..]), (vec![101], &[101][..]));
        assert_eq!(b.machines[&101]["scsi0"], "local-lvm:vm-101-disk-0,discard=on,iothread=1");
        // and nothing at all happens to one that can't be done
        let mut c = config();
        c.insert("hostpci0".into(), json!("0000:01:00"));
        let b = Arc::new(Mutex::new(Box_ { machines: [(101, c)].into(), running: vec![101], ..Default::default() }));
        assert!(proxmox(b.clone()).await.renumber(110, &|_| {}).await.is_err() && b.lock().unwrap().asked.is_empty());
    }

    #[tokio::test]
    async fn certificates_are_renewed_while_it_is_off() {
        let b = Arc::new(Mutex::new(Box_ { machines: [(101, config())].into(), running: vec![101], ..Default::default() }));
        let m = proxmox(b.clone()).await;
        assert_eq!(m.renew_certificates(&|_| {}).await, Ok(()));
        assert_eq!(b.lock().unwrap().asked, ["POST /nodes/a/qemu/101/status/shutdown", "PUT /nodes/a/qemu/101/config efidisk0=local-lvm:vm-101-disk-1,efitype=4m,pre-enrolled-keys=1,size=4M,ms-cert=2023k", "POST /nodes/a/qemu/101/status/start"]);
    }

    #[tokio::test]
    async fn a_disk_only_grows() {
        let b = Arc::new(Mutex::new(Box_ { machines: [(101, config())].into(), ..Default::default() }));
        let m = proxmox(b.clone()).await;
        assert!(m.grow("scsi0", 64).await.is_err() && m.grow("scsi7", 64).await.is_err());
        assert!(b.lock().unwrap().asked.is_empty());
        assert_eq!(told(Error::Refused("500 Internal Server Error can't lock file".into())), "Proxmox says: Internal Server Error can't lock file");
    }
}
