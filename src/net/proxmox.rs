//! The Proxmox VE API, as far as the app uses it: read the machines, change their state.
//! It signs in with an API token, whose role holds only the rights needed.

use crate::core::create::{Network, Place, Storage};
use crate::core::machines::{Action, Guest, Machine, Reading};
use crate::net::tls::{pinned_config, PinState};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NoAnswer,
    /// The server has another certificate than at first contact.
    CertificateChanged,
    TokenRefused,
    /// The token lacks a right.
    NotAllowed,
    /// The server answered with a message of its own.
    Refused(String),
}

impl Error {
    /// What happened and what happens next, for the user.
    pub fn for_people(&self) -> &'static str {
        match self {
            Error::NoAnswer => "The server does not answer. Crawlspace keeps trying.",
            Error::CertificateChanged => "The server's certificate has changed. If you installed it again, press Trust New Certificate.",
            Error::TokenRefused => "The server does not accept the token. Run the command again and paste the new token.",
            Error::NotAllowed => "The token lacks a right. Run the command again and paste the new token.",
            Error::Refused(_) => "The server could not do this. The log says why.",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Refused(why) => write!(f, "refused: {why}"),
            e => write!(f, "{e:?}"),
        }
    }
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Deserialize)]
struct Version {
    version: String,
}

/// One entry of /cluster/resources: a node, a storage or a guest.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Resource {
    r#type: String,
    node: String,
    status: String,
    storage: String,
    shared: u8,
    mem: u64,
    maxmem: u64,
    maxcpu: f64,
    disk: u64,
    maxdisk: u64,
}

/// One entry of /nodes/{node}/storage.
#[derive(Deserialize, Default)]
#[serde(default)]
struct StorageInfo {
    storage: String,
    content: String,
    active: u8,
    enabled: u8,
    avail: u64,
}

#[derive(Deserialize)]
struct Volume {
    volid: String,
}

#[derive(Deserialize)]
struct Bridge {
    iface: String,
}

/// One entry of /nodes/{node}/qemu.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Vm {
    vmid: serde_json::Value,
    name: Option<String>,
    status: String,
    cpus: f64,
    maxmem: u64,
    uptime: u64,
    template: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct TaskStatus {
    status: String,
    exitstatus: Option<String>,
}

#[derive(Deserialize)]
struct AgentResult<T> {
    result: T,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Interface {
    name: String,
    #[serde(rename = "ip-addresses")]
    addresses: Vec<IpAddress>,
}

#[derive(Deserialize)]
struct IpAddress {
    #[serde(rename = "ip-address")]
    ip: String,
    #[serde(rename = "ip-address-type")]
    kind: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OsInfo {
    id: String,
    name: String,
    #[serde(rename = "pretty-name")]
    pretty: String,
}

struct Known {
    /// The guest agent answered this for the machine that is up since then.
    guest: Guest,
    uptime: u64,
    asked: std::time::Instant,
}

pub struct Client {
    base: String,
    auth: String,
    http: reqwest::Client,
    pins: Arc<Mutex<PinState>>,
    guests: Mutex<HashMap<(String, u32), Known>>,
}

impl Client {
    /// `address` is host or host:port; `pins` holds the certificate seen before, if any.
    pub fn new(address: &str, token_id: &str, secret: &str, pins: Arc<Mutex<PinState>>) -> Client {
        let base = if address.contains(':') { format!("https://{address}/api2/json") } else { format!("https://{address}:8006/api2/json") };
        Client::with_base(base, token_id, secret, pins)
    }

    fn with_base(base: String, token_id: &str, secret: &str, pins: Arc<Mutex<PinState>>) -> Client {
        let tls = (*pinned_config(pins.clone())).clone();
        let http = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        Client { base, auth: format!("PVEAPIToken={token_id}={secret}"), http, pins, guests: Mutex::default() }
    }

    async fn send<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T, Error> {
        self.pins.lock().unwrap().changed = false;
        let answer = match req.header("Authorization", &self.auth).send().await {
            Ok(a) => a,
            Err(e) => {
                if self.pins.lock().unwrap().changed {
                    return Err(Error::CertificateChanged);
                }
                log::info!("no answer: {:?}", e.without_url());
                return Err(Error::NoAnswer);
            }
        };
        match answer.status().as_u16() {
            200..=299 => {}
            401 => return Err(Error::TokenRefused),
            403 => return Err(Error::NotAllowed),
            // (the proxy of Proxmox itself: this node or its services are down)
            595..=599 => return Err(Error::NoAnswer),
            n => {
                // Proxmox puts its message in the status line, or in the body
                let line = answer.status().canonical_reason().unwrap_or("").to_string();
                let body = answer.text().await.unwrap_or_default();
                return Err(Error::Refused(format!("{n} {line} {}", body.chars().take(300).collect::<String>())));
            }
        }
        match answer.json::<Data<T>>().await {
            Ok(d) => Ok(d.data),
            Err(e) => Err(Error::Refused(format!("answer not understood: {}", e.without_url()))),
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        self.send(self.http.get(format!("{}{path}", self.base))).await
    }

    /// Reads everything the windows show.
    pub async fn read(&self) -> Result<Reading, Error> {
        let version: Version = self.get("/version").await?;
        let all: Vec<Resource> = self.get("/cluster/resources").await?;
        let mut r = Reading { version: version.version, ..Default::default() };
        let mut shared = vec![];
        for x in &all {
            match x.r#type.as_str() {
                "node" => {
                    r.memory_used += x.mem;
                    r.memory += x.maxmem;
                }
                "storage" => {
                    // storage that several nodes share is listed once for each
                    if x.shared == 1 {
                        if shared.contains(&&x.storage) {
                            continue;
                        }
                        shared.push(&x.storage);
                    }
                    r.storage_used += x.disk;
                    r.storage += x.maxdisk;
                }
                _ => {}
            }
        }
        for node in all.iter().filter(|x| x.r#type == "node" && x.status == "online") {
            let vms: Vec<Vm> = self.get(&format!("/nodes/{}/qemu", node.node)).await?;
            for vm in vms {
                let is_template = matches!(&vm.template, Some(t) if t.as_u64() == Some(1) || t.as_str() == Some("1"));
                let Some(vmid) = vm.vmid.as_u64().or_else(|| vm.vmid.as_str()?.parse().ok()) else { continue };
                if is_template {
                    continue;
                }
                let vmid = vmid as u32;
                let running = vm.status == "running";
                r.machines.push(Machine {
                    vmid,
                    node: node.node.clone(),
                    name: vm.name.unwrap_or_else(|| format!("Machine {vmid}")),
                    running,
                    cpus: vm.cpus.max(1.0) as u32,
                    memory: vm.maxmem,
                    guest: self.guest(&node.node, vmid, running, vm.uptime).await,
                });
            }
        }
        r.machines.sort_by_cached_key(|m| m.name.to_lowercase());
        Ok(r)
    }

    /// What the guest agent says. Asked once per start of the machine, and again now and then,
    /// because an agent answers late, and an address can change.
    async fn guest(&self, node: &str, vmid: u32, running: bool, uptime: u64) -> Guest {
        let key = (node.to_string(), vmid);
        let before = {
            let mut known = self.guests.lock().unwrap();
            if !running {
                // the system stays known, the address is gone
                return known.get_mut(&key).map(|k| { k.uptime = u64::MAX; Guest { address: None, ..k.guest.clone() } }).unwrap_or_default();
            }
            match known.get(&key) {
                Some(k) if uptime >= k.uptime => {
                    let again = Duration::from_secs(if k.guest.address.is_some() { 120 } else { 15 });
                    if k.asked.elapsed() < again {
                        return k.guest.clone();
                    }
                    k.guest.clone()
                }
                Some(k) => Guest { address: None, ..k.guest.clone() },
                None => Guest::default(),
            }
        };
        let agent = format!("/nodes/{node}/qemu/{vmid}/agent");
        let guest = match self.get::<AgentResult<Vec<Interface>>>(&format!("{agent}/network-get-interfaces")).await {
            Ok(i) => {
                let mut g = Guest { address: address_of(&i.result), ..before };
                if g.system.is_none() {
                    if let Ok(os) = self.get::<AgentResult<OsInfo>>(&format!("{agent}/get-osinfo")).await {
                        let os = os.result;
                        g.linux = !os.id.is_empty() && os.id != "mswindows";
                        g.system = [os.pretty, os.name].into_iter().find(|s| !s.is_empty());
                    }
                }
                g
            }
            // no agent in it, or not up yet
            Err(_) => before,
        };
        self.guests.lock().unwrap().insert(key, Known { guest: guest.clone(), uptime, asked: std::time::Instant::now() });
        guest
    }

    /// Asks for the change and waits until Proxmox is done with it.
    pub async fn act(&self, node: &str, vmid: u32, action: Action) -> Result<(), Error> {
        self.ask(reqwest::Method::POST, node, &format!("qemu/{vmid}/status/{}", action.verb()), &[], 600).await
    }

    /// Starts something that Proxmox does as a task on the node, and waits until it is done, for
    /// that many seconds at most.
    pub(crate) async fn ask(&self, method: reqwest::Method, node: &str, path: &str, form: &[(&str, String)], limit: u64) -> Result<(), Error> {
        let mut req = self.http.request(method, format!("{}/nodes/{node}/{path}", self.base));
        if !form.is_empty() {
            req = req.form(form);
        }
        let task: String = self.send(req).await?;
        let end = tokio::time::Instant::now() + Duration::from_secs(limit);
        // (the id of a task has colons, which are fine in a path)
        while tokio::time::Instant::now() < end {
            let s: TaskStatus = match self.get(&format!("/nodes/{node}/tasks/{task}/status")).await {
                Ok(s) => s,
                Err(Error::NoAnswer) => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if s.status == "stopped" {
                let end = s.exitstatus.unwrap_or_default();
                // "WARNINGS: 1" also means done
                return if end == "OK" || end.starts_with("WARNINGS") { Ok(()) } else { Err(Error::Refused(end)) };
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Err(Error::NoAnswer)
    }

    /// A number for a new machine.
    pub(crate) async fn free_number(&self) -> Result<u32, Error> {
        let n: serde_json::Value = self.get("/cluster/nextid").await?;
        n.as_u64().or_else(|| n.as_str()?.parse().ok()).map(|n| n as u32).ok_or_else(|| Error::Refused("no free number".into()))
    }

    pub(crate) async fn volumes(&self, node: &str, storage: &str, content: &str) -> Result<Vec<String>, Error> {
        let v: Vec<Volume> = self.get(&format!("/nodes/{node}/storage/{storage}/content?content={content}")).await?;
        Ok(v.into_iter().map(|v| v.volid).collect())
    }

    /// What each node offers for a new machine. `host` and `name` are those of the connection.
    pub async fn places(&self, host: &str, name: &str) -> Result<Vec<Place>, Error> {
        let all: Vec<Resource> = self.get("/cluster/resources").await?;
        let nodes: Vec<&Resource> = all.iter().filter(|x| x.r#type == "node" && x.status == "online").collect();
        let mut out = vec![];
        for n in &nodes {
            let node = &n.node;
            let stores: Vec<StorageInfo> = self.get(&format!("/nodes/{node}/storage?enabled=1")).await?;
            let stores: Vec<&StorageInfo> = stores.iter().filter(|s| s.active == 1 && s.enabled == 1).collect();
            // (Proxmox 9.2 split "images" into parts; "vm-vol" is the disks)
            let with = |kinds: &'static [&'static str]| stores.iter().filter(move |s| s.content.split(',').any(|c| kinds.contains(&c.trim())));
            let mut storages: Vec<Storage> = with(&["images", "vm-vol"]).map(|s| Storage { name: s.storage.clone(), free: s.avail }).collect();
            storages.sort_by_key(|s| std::cmp::Reverse(s.free));
            let image_storage = with(&["import"]).max_by_key(|s| (s.storage == "local", s.avail)).map(|s| s.storage.clone());
            let images = match &image_storage {
                Some(s) => self.volumes(node, s, "import").await?,
                None => vec![],
            };
            let mut isos = vec![];
            for s in with(&["iso"]) {
                // (a storage that does not answer is no reason to offer nothing)
                isos.extend(self.volumes(node, &s.storage, "iso").await.unwrap_or_default());
            }
            isos.retain(|v| v.to_lowercase().ends_with(".iso"));
            out.push(Place {
                host: host.into(),
                label: if nodes.len() == 1 { name.into() } else { format!("{name}, {node}") },
                node: node.clone(),
                cpus: n.maxcpu.max(1.0) as u32,
                memory: n.maxmem,
                memory_free: n.maxmem.saturating_sub(n.mem),
                storages,
                networks: self.networks(node).await?,
                image_storage,
                images,
                isos,
            });
        }
        out.sort_by_cached_key(|p| p.label.to_lowercase());
        Ok(out)
    }

    /// The bridges of the node, and the VLANs that its machines use on them; what most machines
    /// use comes first, as a new one probably belongs beside them.
    async fn networks(&self, node: &str) -> Result<Vec<Network>, Error> {
        let bridges: Vec<Bridge> = self.get(&format!("/nodes/{node}/network?type=any_bridge")).await?;
        let mut used: Vec<(Network, usize)> = bridges.into_iter().map(|b| (Network { bridge: b.iface, vlan: None }, 0)).collect();
        let bridges: Vec<String> = used.iter().map(|(n, _)| n.bridge.clone()).collect();
        let vms: Vec<Vm> = self.get(&format!("/nodes/{node}/qemu")).await?;
        for vm in vms {
            let Some(vmid) = vm.vmid.as_u64().or_else(|| vm.vmid.as_str()?.parse().ok()) else { continue };
            let config: HashMap<String, serde_json::Value> = self.get(&format!("/nodes/{node}/qemu/{vmid}/config")).await?;
            let Some(net) = config.get("net0").and_then(|n| Network::of(n.as_str()?)).filter(|n| bridges.contains(&n.bridge)) else { continue };
            match used.iter_mut().find(|(n, _)| *n == net) {
                Some((_, count)) => *count += 1,
                None => used.push((net, 1)),
            }
        }
        used.sort_by(|(a, m), (b, n)| n.cmp(m).then_with(|| a.label().cmp(&b.label())));
        Ok(used.into_iter().map(|(n, _)| n).collect())
    }
}

/// The address to reach a machine at: the first IPv4 one that is not its own loopback or one of
/// a container network inside it.
fn address_of(all: &[Interface]) -> Option<String> {
    all.iter()
        .filter(|i| i.name != "lo" && !["docker", "br-", "veth", "virbr", "tailscale", "wg"].iter().any(|p| i.name.starts_with(p)))
        .flat_map(|i| &i.addresses)
        .find(|a| a.kind == "ipv4" && !a.ip.starts_with("127.") && !a.ip.starts_with("169.254."))
        .map(|a| a.ip.clone())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A made-up Proxmox: answers each request with what `answer` returns for "GET /path".
    pub async fn server(answer: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static) -> Client {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api2/json", l.local_addr().unwrap());
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut got = vec![];
                    let mut buf = [0u8; 4096];
                    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut buf).await {
                            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                            _ => return,
                        }
                    }
                    let head = got.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let length = String::from_utf8_lossy(&got[..head]).to_lowercase().split("content-length: ").nth(1).and_then(|l| l.split("\r\n").next()?.parse().ok()).unwrap_or(0);
                    while got.len() < head + length {
                        match s.read(&mut buf).await {
                            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                            _ => return,
                        }
                    }
                    let text = String::from_utf8_lossy(&got).to_string();
                    let line = text.lines().next().unwrap().replace("/api2/json", "").replace(" HTTP/1.1", "");
                    let (code, body) = answer(&line, &text);
                    let _ = s.write_all(format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        Client::with_base(base, "crawlspace@pve!app", "secret", Arc::default())
    }

    #[tokio::test]
    async fn reads_machines() {
        let c = server(|line, text| {
            assert!(text.to_lowercase().contains("authorization: pveapitoken=crawlspace@pve!app=secret"));
            let body = match line {
                "GET /version" => r#"{"data":{"version":"9.3.1","release":"9.3"}}"#,
                "GET /cluster/resources" => {
                    r#"{"data":[
                    {"type":"node","node":"a","status":"online","mem":10,"maxmem":100,"disk":1,"maxdisk":2},
                    {"type":"node","node":"b","status":"offline"},
                    {"type":"storage","node":"a","storage":"nas","shared":1,"disk":5,"maxdisk":50},
                    {"type":"storage","node":"b","storage":"nas","shared":1,"disk":5,"maxdisk":50},
                    {"type":"storage","node":"a","storage":"local","shared":0,"disk":1,"maxdisk":7},
                    {"type":"qemu","node":"a","vmid":101}]}"#
                }
                "GET /nodes/a/qemu" => {
                    r#"{"data":[
                    {"vmid":102,"name":"web","status":"stopped","cpus":2,"maxmem":2048,"uptime":0},
                    {"vmid":"101","name":"Files","status":"running","cpus":4,"maxmem":4096,"uptime":50},
                    {"vmid":900,"name":"base","status":"stopped","template":1}]}"#
                }
                "GET /nodes/a/qemu/101/agent/network-get-interfaces" => {
                    r#"{"data":{"result":[
                    {"name":"lo","ip-addresses":[{"ip-address":"127.0.0.1","ip-address-type":"ipv4","prefix":8}]},
                    {"name":"docker0","ip-addresses":[{"ip-address":"172.17.0.1","ip-address-type":"ipv4","prefix":16}]},
                    {"name":"sit0"},
                    {"name":"eth0","ip-addresses":[{"ip-address":"fe80::1","ip-address-type":"ipv6","prefix":64},{"ip-address":"192.168.1.31","ip-address-type":"ipv4","prefix":24}]}]}}"#
                }
                "GET /nodes/a/qemu/101/agent/get-osinfo" => r#"{"data":{"result":{"id":"ubuntu","name":"Ubuntu","pretty-name":"Ubuntu 26.04 LTS"}}}"#,
                other => panic!("{other}"),
            };
            (200, body.into())
        })
        .await;
        let r = c.read().await.unwrap();
        assert_eq!((r.version.as_str(), r.memory_used, r.memory, r.storage_used, r.storage), ("9.3.1", 10, 100, 6, 57));
        assert_eq!(r.machines.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Files", "web"]);
        let m = &r.machines[0];
        assert_eq!((m.vmid, m.running, m.cpus), (101, true, 4));
        assert_eq!(m.guest, Guest { address: Some("192.168.1.31".into()), system: Some("Ubuntu 26.04 LTS".into()), linux: true });
        assert!(!r.machines[1].running);
    }

    #[tokio::test]
    async fn reads_what_a_node_offers() {
        let c = server(|line, _| {
            let body = match line {
                "GET /cluster/resources" => r#"[{"type":"node","node":"a","status":"online","mem":10,"maxmem":100,"maxcpu":16},{"type":"node","node":"b","status":"offline"}]"#,
                "GET /nodes/a/storage?enabled=1" => {
                    r#"[{"storage":"local","content":"iso,vztmpl,import","active":1,"enabled":1,"avail":5},
                    {"storage":"small","content":"images,rootdir","active":1,"enabled":1,"avail":7},
                    {"storage":"big","content":"rootdir,vm-vol","active":1,"enabled":1,"avail":70},
                    {"storage":"gone","content":"images","active":0,"enabled":1,"avail":700}]"#
                }
                "GET /nodes/a/storage/local/content?content=import" => r#"[{"volid":"local:import/crawlspace-ubuntu-26.04.qcow2","size":1}]"#,
                "GET /nodes/a/storage/local/content?content=iso" => r#"[{"volid":"local:iso/debian.iso"},{"volid":"local:iso/tool.img"}]"#,
                "GET /nodes/a/network?type=any_bridge" => r#"[{"iface":"vmbr0"},{"iface":"vmbr1"}]"#,
                "GET /nodes/a/qemu" => r#"[{"vmid":1,"status":"stopped"},{"vmid":2,"status":"stopped"},{"vmid":3,"status":"stopped"}]"#,
                "GET /nodes/a/qemu/3/config" => r#"{"net0":"virtio=X,bridge=vmbr1","cores":2}"#,
                l if l.ends_with("/config") => r#"{"net0":"virtio=X,bridge=vmbr0,tag=2"}"#,
                other => panic!("{other}"),
            };
            (200, format!(r#"{{"data":{body}}}"#))
        })
        .await;
        let p = c.places("proxmox-1", "Attic").await.unwrap();
        assert_eq!(p.len(), 1);
        let p = &p[0];
        assert_eq!((p.label.as_str(), p.cpus, p.memory_free), ("Attic", 16, 90));
        assert_eq!(p.storages.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["big", "small"]);
        assert_eq!(p.networks.iter().map(|n| n.label()).collect::<Vec<_>>(), ["vmbr0, VLAN 2", "vmbr1", "vmbr0"]);
        assert_eq!((p.image_storage.as_deref(), p.images.len(), p.isos.len()), (Some("local"), 1, 1));
    }

    #[tokio::test]
    async fn waits_for_the_task_and_reports_its_end() {
        let asked = Mutex::new(0);
        let c = server(move |line, _| {
            let body = if line.starts_with("POST /nodes/a/qemu/7/status/shutdown") {
                r#"{"data":"UPID:a:0001:0002:0003:qmshutdown:7:crawlspace@pve!app:"}"#.to_string()
            } else if line.starts_with("POST") {
                r#"{"data":"UPID:a:1:2:3:qmstart:7:x:"}"#.to_string()
            } else if line.contains("qmshutdown") {
                let mut n = asked.lock().unwrap();
                *n += 1;
                if *n < 2 { r#"{"data":{"status":"running"}}"#.into() } else { r#"{"data":{"status":"stopped","exitstatus":"OK"}}"#.into() }
            } else {
                r#"{"data":{"status":"stopped","exitstatus":"no such volume"}}"#.into()
            };
            (200, body)
        })
        .await;
        assert_eq!(c.act("a", 7, Action::ShutDown).await, Ok(()));
        assert_eq!(c.act("a", 7, Action::Start).await, Err(Error::Refused("no such volume".into())));
    }

    #[tokio::test]
    async fn errors_are_told_apart() {
        for (code, want) in [(401, Error::TokenRefused), (403, Error::NotAllowed), (595, Error::NoAnswer)] {
            assert_eq!(server(move |_, _| (code, String::new())).await.read().await, Err(want));
        }
        let c = Client::with_base("http://127.0.0.1:1/api2/json".into(), "x", "y", Arc::default());
        assert_eq!(c.read().await, Err(Error::NoAnswer));
    }

    /// Answers every request over TLS with a certificate of its own making; returns its port.
    async fn tls_server() -> u16 {
        let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_string()]).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.key_pair.serialize_der());
        let config = rustls::ServerConfig::builder_with_provider(crate::net::tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key.into())
            .unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let Ok(mut s) = tls.accept(s).await else { continue };
                let _ = s.read(&mut [0u8; 4096]).await;
                let body = r#"{"data":{"version":"9.3.1"}}"#;
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                let _ = s.shutdown().await;
            }
        });
        port
    }

    #[tokio::test]
    async fn another_certificate_is_refused_until_it_is_trusted() {
        let pins: Arc<Mutex<PinState>> = Arc::default();
        let ask = |port| {
            let c = Client::new(&format!("127.0.0.1:{port}"), "crawlspace@pve!app", "secret", pins.clone());
            async move { c.get::<Version>("/version").await.map(|v| v.version) }
        };
        let first = tls_server().await;
        assert_eq!(ask(first).await, Ok("9.3.1".into()));
        assert_eq!(ask(first).await, Ok("9.3.1".into()));
        let other = tls_server().await;
        assert_eq!(ask(other).await, Err(Error::CertificateChanged));
        pins.lock().unwrap().pinned.clear();
        assert_eq!(ask(other).await, Ok("9.3.1".into()));
    }
}
