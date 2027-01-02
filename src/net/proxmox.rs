//! The Proxmox VE API, as far as the app uses it: read the machines, change their state.
//! It signs in with an API token, whose role holds only the rights needed.

use crate::core::create::{Network, Place, Storage};
use crate::core::watch::Space;
use crate::core::machines::{self, Action, Guest, Machine, Node, Reading};
use crate::core::settings::{Connection, Peer};
use crate::net::tls::{pinned_config, PinState};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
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
            Error::TokenRefused => "The server does not accept the token. Replace it with a new one.",
            Error::NotAllowed => "The token lacks a right. Settings > Connections says what to do.",
            Error::Refused(_) => "The server could not do this. The logs under Settings > Crawlspace say why.",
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
    name: Option<String>,
    vmid: Option<u32>,
    template: u8,
    mem: u64,
    maxmem: u64,
    cpu: f64,
    maxcpu: f64,
    disk: u64,
    maxdisk: u64,
    plugintype: String,
    shared: u8,
    uptime: u64,
}

/// A machine or a container, and its network cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub node: String,
    pub vmid: u32,
    pub name: String,
    pub container: bool,
    pub running: bool,
    pub macs: Vec<String>,
}

impl Card {
    pub fn has(&self, mac: &str) -> bool {
        self.macs.iter().any(|m| m.eq_ignore_ascii_case(mac))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub name: String,
    pub macs: Vec<String>,
    pub disks: Vec<String>,
    pub protected: bool,
    pub template: bool,
}

/// The MAC address in the line of a network card.
fn mac_in(line: &serde_json::Value) -> Option<String> {
    let mac = |v: &&str| v.len() == 17 && v.split(':').count() == 6 && v.chars().all(|c| c == ':' || c.is_ascii_hexdigit());
    line.as_str()?.split(',').filter_map(|p| p.split_once('=')).map(|(_, v)| v).find(mac).map(String::from)
}

fn macs(config: &HashMap<String, serde_json::Value>) -> Vec<String> {
    let mut all: Vec<String> = config.iter().filter(|(k, _)| k.strip_prefix("net").is_some_and(|n| n.parse::<u32>().is_ok())).filter_map(|(_, v)| mac_in(v)).collect();
    all.sort();
    all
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
    #[serde(default)]
    r#type: String,
}

#[derive(Deserialize)]
struct Volume {
    volid: String,
}

#[derive(Deserialize)]
struct Bridge {
    iface: String,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default, rename = "vlan-id")]
    vlan: serde_json::Value,
    #[serde(default, rename = "vlan-raw-device")]
    on: Option<String>,
}

/// One entry of /cluster/status: the cluster itself, or a node. A server on its own has one node.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Member {
    r#type: String,
    name: String,
    ip: Option<String>,
    online: Option<u8>,
    quorate: Option<u8>,
    local: Option<u8>,
    #[serde(rename = "cluster-id")]
    id: Option<String>,
}

/// One entry of /nodes/{node}/certificates/info.
#[derive(Deserialize)]
struct Certificate {
    filename: String,
    fingerprint: Option<String>,
}

/// One entry of /nodes/{node}/qemu, or of /nodes/{node}/lxc for a container.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Vm {
    vmid: serde_json::Value,
    name: Option<String>,
    status: String,
    cpus: f64,
    cpu: f64,
    mem: u64,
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

/// The system of a machine whose settings in Proxmox say that it is one.
const WINDOWS: &str = "Windows";

struct Known {
    /// The guest agent answered this for the machine that is up since then.
    guest: Guest,
    uptime: u64,
    /// None: ask again now.
    asked: Option<std::time::Instant>,
}

/// A way to the server: "host" or "host:port" as in the settings, and the start of its API.
#[derive(Clone, Default)]
struct Way {
    address: String,
    base: String,
    /// Its name in the cluster; empty until it is known.
    node: String,
    /// The user put it in the list. The others are hosts that the cluster told of.
    typed: bool,
    /// It answered for another cluster.
    foreign: bool,
}

impl Way {
    fn to(address: &str) -> Way {
        let base = if address.contains(':') { format!("https://{address}/api2/json") } else { format!("https://{address}:8006/api2/json") };
        Way { address: address.into(), base, ..Default::default() }
    }

    fn typed(p: &Peer) -> Way {
        Way { node: p.name.clone(), typed: true, ..Way::to(&p.address) }
    }

    fn host(&self) -> &str {
        self.address.split(':').next().unwrap_or_default()
    }
}

/// The name in DNS of a host of the cluster: with the same domain as the one that the user typed,
/// or else as it is.
async fn dns_name(node: &str, like: &str) -> Option<String> {
    let domain = like.split_once('.').filter(|_| !crate::core::settings::is_ip(like)).map(|(_, d)| format!("{node}.{d}"));
    for name in domain.into_iter().chain([node.to_string()]) {
        if tokio::net::lookup_host((name.as_str(), 8006)).await.is_ok_and(|mut a| a.next().is_some()) {
            return Some(name);
        }
    }
    None
}

/// One server, or one cluster: every host of a cluster answers for all of them, so when one is
/// off the next one is asked, in the order of the user's list. It goes back to one higher up
/// when that answers again.
pub struct Client {
    /// Those from the settings first, then the other hosts of the cluster.
    ways: Mutex<Vec<Way>>,
    now: AtomicUsize,
    /// The name of the cluster that was read, and its hosts. None: nothing was read yet.
    known: Mutex<Option<(String, Vec<String>)>>,
    looked: Mutex<Option<std::time::Instant>>,
    peers: Mutex<Vec<Peer>>,
    peers_read: Mutex<Option<std::time::Instant>>,
    /// When the token had all rights. They are not asked for again for an hour.
    rights_read: Mutex<Option<std::time::Instant>>,
    auth: String,
    http: reqwest::Client,
    pins: Arc<Mutex<PinState>>,
    guests: Mutex<HashMap<(String, u32), Known>>,
}

impl Client {
    /// `pins` gets the certificates seen before, by host.
    pub fn new(to: &Connection, secret: &str, pins: Arc<Mutex<PinState>>) -> Client {
        let hosts = to.order();
        for h in hosts.iter().filter(|h| !h.fingerprint.is_empty()) {
            pins.lock().unwrap().pinned.insert(h.host().into(), h.fingerprint.clone());
        }
        let c = Client::with_ways(hosts.iter().map(Way::typed).collect(), &to.token_id, secret, pins);
        if !to.cluster.is_empty() {
            *c.known.lock().unwrap() = Some((to.cluster.clone(), to.peers.iter().map(|p| p.name.clone()).collect()));
        } else if hosts.len() > 1 && hosts.iter().any(|h| !h.name.is_empty()) {
            // (one of them was read, and it is in no cluster)
            *c.known.lock().unwrap() = Some(Default::default());
        }
        c.use_peers(to.peers.clone());
        c
    }

    /// The user's list with what is known of each by now.
    pub fn hosts(&self) -> Vec<Peer> {
        let ways = self.ways.lock().unwrap();
        let pins = self.pins.lock().unwrap();
        let of = |w: &Way| Peer { name: w.node.clone(), address: w.address.clone(), fingerprint: pins.pinned.get(w.host()).filter(|_| !w.foreign).cloned().unwrap_or_default() };
        ways.iter().filter(|w| w.typed).map(of).collect()
    }

    fn with_ways(ways: Vec<Way>, token_id: &str, secret: &str, pins: Arc<Mutex<PinState>>) -> Client {
        let tls = (*pinned_config(pins.clone())).clone();
        let http = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        Client {
            ways: Mutex::new(ways),
            now: AtomicUsize::new(0),
            known: Mutex::default(),
            looked: Mutex::default(),
            peers: Mutex::default(),
            peers_read: Mutex::default(),
            rights_read: Mutex::default(),
            auth: format!("PVEAPIToken={token_id}={secret}"),
            http,
            pins,
            guests: Mutex::default(),
        }
    }

    /// The one from the settings.
    fn first(&self) -> Way {
        self.ways.lock().unwrap()[0].clone()
    }

    fn way(&self) -> Way {
        let ways = self.ways.lock().unwrap();
        ways[self.now.load(Ordering::Relaxed).min(ways.len() - 1)].clone()
    }

    /// The address that answers now.
    pub fn address(&self) -> String {
        self.way().address
    }

    /// Takes over the other hosts of the cluster and their certificates.
    fn use_peers(&self, peers: Vec<Peer>) {
        let now = self.way();
        let mut ways = self.ways.lock().unwrap();
        let before: Vec<Way> = ways.iter().filter(|w| !w.typed).cloned().collect();
        ways.retain(|w| w.typed);
        let mut pins = self.pins.lock().unwrap();
        for p in &peers {
            // (the one in use proves itself: its certificate is the pinned one already)
            if p.address != now.host() && !p.fingerprint.is_empty() {
                pins.pinned.insert(p.address.clone(), p.fingerprint.clone());
            }
            match ways.iter_mut().find(|w| w.host() == p.address || w.node == p.name) {
                Some(w) => w.node = p.name.clone(),
                None => {
                    let foreign = before.iter().any(|w| w.address == p.address && w.foreign);
                    ways.push(Way { node: p.name.clone(), foreign, ..Way::to(&p.address) });
                }
            }
        }
        // the list can have another order than before
        let place = ways.iter().position(|w| w.address == now.address).or(ways.iter().position(|w| !now.node.is_empty() && w.node == now.node));
        self.now.store(place.unwrap_or(0), Ordering::Relaxed);
        *self.peers.lock().unwrap() = peers;
    }

    /// Asks for the certificates of the other hosts, over the connection that is trusted already.
    /// Proxmox renews them now and then, so this is done again every hour.
    async fn read_peers(&self, nodes: &[Node]) {
        let known = self.peers.lock().unwrap().clone();
        let new = nodes.iter().filter(|n| n.online).any(|n| known.iter().all(|p| p.name != n.name));
        let fresh = self.peers_read.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(if new { 60 } else { 3600 }));
        if nodes.len() < 2 || fresh {
            return;
        }
        *self.peers_read.lock().unwrap() = Some(std::time::Instant::now());
        let mut peers = vec![];
        for n in nodes {
            let before = known.iter().find(|p| p.name == n.name).cloned();
            // (a host that DNS does not know can't be asked in place of this one)
            let typed = || self.ways.lock().unwrap().iter().find(|w| w.typed && w.node == n.name && !crate::core::settings::is_ip(&w.address)).map(|w| w.host().to_string());
            let Some(address) = dns_name(&n.name, self.first().host()).await.or_else(typed) else {
                log::info!("DNS does not know the host {}", n.name);
                peers.extend(before);
                continue;
            };
            let all: Vec<Certificate> = if n.online { self.get(&format!("/nodes/{}/certificates/info", n.name)).await.unwrap_or_default() } else { vec![] };
            // the user's own certificate, if there is one, is what the server shows
            let one = ["pveproxy-ssl.pem", "pve-ssl.pem"].iter().find_map(|f| all.iter().find(|c| c.filename.ends_with(f)));
            let fingerprint = one.and_then(|c| c.fingerprint.as_ref()).map(|f| f.replace(':', "").to_lowercase());
            peers.extend(fingerprint.map(|fingerprint| Peer { name: n.name.clone(), address, fingerprint }).or(before));
        }
        if peers != known {
            self.use_peers(peers);
        }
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

    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        self.get_at(&self.way(), path).await
    }

    async fn get_at<T: DeserializeOwned>(&self, way: &Way, path: &str) -> Result<T, Error> {
        self.send(self.http.get(format!("{}{path}", way.base))).await
    }

    /// Asks a host who it is, and keeps that. True: it leads to the same cluster as the others, so
    /// it can be used. The numbers of machines would mean other machines anywhere else. `whole`:
    /// its cluster must have a majority too, which a host that has just started may not see yet.
    async fn try_way(&self, way: &Way, whole: bool) -> bool {
        let Ok(members) = self.get_at::<Vec<Member>>(way, "/cluster/status").await else { return false };
        let cluster = members.iter().find(|m| m.r#type == "cluster");
        let ours = match &*self.known.lock().unwrap() {
            None => true,
            Some((name, nodes)) => cluster.is_some_and(|c| &c.name == name) && (nodes.is_empty() || members.iter().any(|m| m.r#type == "node" && nodes.contains(&m.name))),
        };
        let here = members.iter().find(|m| m.local == Some(1)).map(|m| m.name.clone()).unwrap_or_default();
        let mut ways = self.ways.lock().unwrap();
        if let Some(w) = ways.iter_mut().find(|w| w.address == way.address) {
            if w.foreign == ours {
                log::info!("{} {}", way.address, if ours { "is of this cluster" } else { "is not of this cluster, so it is not used" });
            }
            w.foreign = !ours;
            w.node = if ours { here } else { String::new() };
        }
        ours && (!whole || cluster.is_none_or(|c| c.quorate != Some(0)))
    }

    fn take(&self, way: &Way) {
        let ways = self.ways.lock().unwrap();
        if let Some(i) = ways.iter().position(|w| w.address == way.address) {
            self.now.store(i, Ordering::Relaxed);
        }
    }

    /// Goes back to a host higher up in the list once it answers again, and finds out which hosts
    /// the typed names lead to. Asks at most every half minute, and can be dropped at any time.
    pub async fn look_around(&self) {
        let ways = self.ways.lock().unwrap().clone();
        let now = self.now.load(Ordering::Relaxed);
        // (only a cluster that was read can tell a host of it from another)
        if self.known.lock().unwrap().is_none() || self.looked.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        *self.looked.lock().unwrap() = Some(std::time::Instant::now());
        let asked = ways.iter().enumerate().filter(|(i, w)| *i < now || *i > now && w.typed && w.node.is_empty());
        futures_util::future::join_all(asked.map(|(i, w)| async move {
            // (of several, the one highest up stays)
            if self.try_way(w, true).await && i < self.now.load(Ordering::Relaxed) {
                log::info!("back to {}", w.address);
                self.take(w);
            }
        }))
        .await;
    }

    /// Reads everything the windows show. When the server does not answer, the other hosts of its
    /// cluster are asked, from the top of the list.
    pub async fn read(&self) -> Result<Reading, Error> {
        let r = self.read_here().await;
        if r != Err(Error::NoAnswer) {
            return r;
        }
        let was = self.way().address;
        let ways = self.ways.lock().unwrap().clone();
        for w in ways.iter().filter(|w| w.address != was) {
            if self.try_way(w, false).await {
                log::info!("another host of the cluster answers");
                self.take(w);
                return self.read_here().await;
            }
        }
        r
    }

    /// What the token may not do. A server that does not say gets no blame.
    async fn lacking(&self) -> Vec<&'static str> {
        if self.rights_read.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(3600)) {
            return vec![];
        }
        // (by path; the app's own command gives all of them for everything)
        let Ok(paths) = self.get::<HashMap<String, HashMap<String, serde_json::Value>>>("/access/permissions").await else { return vec![] };
        let rights: Vec<String> = paths.into_values().flat_map(HashMap::into_keys).collect();
        let l = crate::core::settings::lacking(&rights);
        if l.is_empty() {
            *self.rights_read.lock().unwrap() = Some(std::time::Instant::now());
        }
        l
    }

    async fn read_here(&self) -> Result<Reading, Error> {
        let way = self.way();
        let version: Version = self.get("/version").await?;
        let members: Vec<Member> = self.get("/cluster/status").await?;
        let all: Vec<Resource> = self.get("/cluster/resources").await?;
        let cluster = members.iter().find(|m| m.r#type == "cluster");
        let mut r = Reading {
            version: version.version,
            lacking: self.lacking().await,
            cluster: cluster.map(|c| c.name.clone()).unwrap_or_default(),
            no_majority: cluster.is_some_and(|c| c.quorate == Some(0)),
            // (without an id, the cluster's name and hosts tell it from another)
            id: members.iter().find_map(|m| m.id.clone()).or(cluster.map(|c| {
                let mut nodes: Vec<&str> = members.iter().filter(|m| m.r#type == "node").map(|m| m.name.as_str()).collect();
                nodes.sort();
                format!("{} {}", c.name, nodes.join(" "))
            })).unwrap_or_default(),
            ..Default::default()
        };
        for m in members.iter().filter(|m| m.r#type == "node") {
            let mut n = Node { name: m.name.clone(), address: m.ip.clone(), online: m.online != Some(0), ..Default::default() };
            for x in all.iter().filter(|x| x.node == m.name) {
                match x.r#type.as_str() {
                    "node" => (n.memory_used, n.memory, n.cpu, n.cpus, n.uptime) = (x.mem, x.maxmem, x.cpu, x.maxcpu as u32, x.uptime),
                    "storage" => {
                        n.storage_used += x.disk;
                        n.storage += x.maxdisk;
                        let twice = x.shared == 1 && r.nodes.iter().any(|o: &Node| o.stores.iter().any(|s| s.name == x.storage));
                        if x.maxdisk > 0 && !twice && !["nfs", "cifs"].contains(&x.plugintype.as_str()) {
                            n.stores.push(Space { name: x.storage.clone(), used: x.disk, total: x.maxdisk });
                        }
                    }
                    _ => {}
                }
            }
            r.nodes.push(n);
        }
        r.nodes.sort_by_cached_key(|n| n.name.to_lowercase());
        for n in &mut r.nodes {
            let node = &n.name;
            let vms = if n.online { self.get::<Vec<Vm>>(&format!("/nodes/{node}/qemu")).await } else { Err(Error::NoAnswer) };
            let vms = match vms {
                Ok(v) => v,
                // one host that is off takes nothing from the others; the cluster still knows its machines
                Err(Error::NoAnswer) if members.len() > 1 => {
                    n.online = false;
                    for x in all.iter().filter(|x| matches!(x.r#type.as_str(), "qemu" | "lxc") && &x.node == node && x.template == 0) {
                        let Some(vmid) = x.vmid else { continue };
                        let name = x.name.clone().unwrap_or_else(|| format!("Machine {vmid}"));
                        r.machines.push(Machine { vmid, node: node.clone(), name, away: true, container: x.r#type == "lxc", cpus: x.maxcpu.max(1.0) as u32, memory: x.maxmem, ..Default::default() });
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            // (a token may see none of them, which is no problem)
            let boxes = self.get::<Vec<Vm>>(&format!("/nodes/{node}/lxc")).await.unwrap_or_default();
            for (vm, container) in vms.into_iter().map(|v| (v, false)).chain(boxes.into_iter().map(|v| (v, true))) {
                let is_template = matches!(&vm.template, Some(t) if t.as_u64() == Some(1) || t.as_str() == Some("1"));
                let Some(vmid) = vm.vmid.as_u64().or_else(|| vm.vmid.as_str()?.parse().ok()) else { continue };
                if is_template {
                    continue;
                }
                let vmid = vmid as u32;
                let running = vm.status == "running";
                r.machines.push(Machine {
                    vmid,
                    node: node.clone(),
                    name: vm.name.unwrap_or_else(|| format!("Machine {vmid}")),
                    running,
                    away: false,
                    cpus: vm.cpus.max(1.0) as u32,
                    memory: vm.maxmem,
                    used: if running { Some((vm.cpu, vm.mem)) } else { None },
                    uptime: if running { vm.uptime } else { 0 },
                    container,
                    guest: if container { self.container(node, vmid, running, vm.uptime).await } else { self.guest(node, vmid, running, vm.uptime).await },
                    ..Default::default()
                });
            }
        }
        *self.known.lock().unwrap() = Some((r.cluster.clone(), r.nodes.iter().map(|n| n.name.clone()).collect()));
        let here = members.iter().find(|m| m.local == Some(1)).map(|m| m.name.clone()).unwrap_or_default();
        {
            let mut ways = self.ways.lock().unwrap();
            if let Some(w) = ways.iter_mut().find(|w| w.address == way.address) {
                (w.node, w.foreign) = (here.clone(), false);
            }
        }
        // (Proxmox gives them in any order, and names can repeat)
        r.machines.sort_by_cached_key(|m| (m.name.to_lowercase(), m.vmid));
        self.read_peers(&r.nodes).await;
        r.peers = self.peers.lock().unwrap().clone();
        // (a host that got its name is there only once)
        self.use_peers(r.peers.clone());
        r.ways = self.ways.lock().unwrap().iter().map(|w| machines::Way { address: w.address.clone(), node: w.node.clone(), used: w.address == way.address, foreign: w.foreign }).collect();
        r.instead = if self.now.load(Ordering::Relaxed) == 0 { String::new() } else { here };
        Ok(r)
    }

    /// The next reading asks this machine's guest agent again.
    pub fn ask_again(&self, vmid: u32) {
        self.guests.lock().unwrap().iter_mut().filter(|(k, _)| k.1 == vmid).for_each(|(_, k)| k.asked = None);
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
                    if k.asked.is_some_and(|t| t.elapsed() < again) {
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
                // (each time, as a machine can go to a new release)
                if let Ok(os) = self.get::<AgentResult<OsInfo>>(&format!("{agent}/get-osinfo")).await {
                    let os = os.result;
                    g.windows = os.id == "mswindows";
                    g.linux = !os.id.is_empty() && !g.windows;
                    g.system = [os.pretty, os.name].into_iter().find(|s| !s.is_empty()).or(g.system);
                }
                g
            }
            // no agent in it, or not up yet: at least its settings tell a Windows
            Err(_) if before.system.is_none() => match self.get::<HashMap<String, serde_json::Value>>(&format!("/nodes/{node}/qemu/{vmid}/config")).await {
                Ok(c) if c.get("ostype").and_then(|t| t.as_str()).is_some_and(|t| t.starts_with('w')) => Guest { system: Some(WINDOWS.into()), windows: true, ..before },
                _ => before,
            },
            Err(_) => before,
        };
        self.guests.lock().unwrap().insert(key, Known { guest: guest.clone(), uptime, asked: Some(std::time::Instant::now()) });
        guest
    }

    /// What a container is: Proxmox knows its system by itself.
    async fn container(&self, node: &str, vmid: u32, running: bool, uptime: u64) -> Guest {
        let key = (node.to_string(), vmid);
        if let Some(k) = self.guests.lock().unwrap().get(&key) {
            if k.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(120)) && (uptime >= k.uptime) == running {
                return k.guest.clone();
            }
        }
        let c: HashMap<String, serde_json::Value> = self.get(&format!("/nodes/{node}/lxc/{vmid}/config")).await.unwrap_or_default();
        let kind = c.get("ostype").and_then(|t| t.as_str()).unwrap_or_default();
        let system = kind.chars().next().map(|f| format!("{}{}", f.to_uppercase(), &kind[f.len_utf8()..]));
        let all: Vec<serde_json::Value> = if running { self.get(&format!("/nodes/{node}/lxc/{vmid}/interfaces")).await.unwrap_or_default() } else { vec![] };
        let address = all.iter().filter(|i| i["name"] != "lo").find_map(|i| i["inet"].as_str()?.split('/').next().map(String::from));
        let guest = Guest { address, system, linux: true, windows: false };
        self.guests.lock().unwrap().insert(key, Known { guest: guest.clone(), uptime: if running { uptime } else { u64::MAX }, asked: Some(std::time::Instant::now()) });
        guest
    }

    /// Asks for the change and waits until Proxmox is done with it.
    pub async fn act(&self, node: &str, vmid: u32, action: Action) -> Result<(), Error> {
        self.ask(reqwest::Method::POST, node, &format!("qemu/{vmid}/status/{}", action.verb()), &[], 600).await
    }

    /// The same for a container.
    pub async fn act_container(&self, node: &str, vmid: u32, action: Action) -> Result<(), Error> {
        self.ask(reqwest::Method::POST, node, &format!("lxc/{vmid}/status/{}", action.verb()), &[], 600).await
    }

    /// All machines and containers of the server or its cluster with their MAC addresses, and
    /// whether that is certain: not while a host is off.
    pub async fn cards(&self) -> Result<(Vec<Card>, bool), Error> {
        let all: Vec<Resource> = self.get("/cluster/resources").await?;
        let mut whole = !all.iter().any(|r| r.r#type == "node" && r.status != "online");
        let mut cards = vec![];
        for r in all.iter().filter(|r| matches!(r.r#type.as_str(), "qemu" | "lxc")) {
            let Some(vmid) = r.vmid else { continue };
            match self.get::<HashMap<String, serde_json::Value>>(&format!("/nodes/{}/{}/{vmid}/config", r.node, r.r#type)).await {
                Ok(c) => cards.push(Card { node: r.node.clone(), vmid, name: r.name.clone().unwrap_or_default(), container: r.r#type == "lxc", running: r.status == "running", macs: macs(&c) }),
                Err(e) => {
                    log::warn!("network cards of {vmid}: {e}");
                    whole = false;
                }
            }
        }
        Ok((cards, whole))
    }

    /// What a machine is, before it is deleted.
    pub async fn config(&self, node: &str, vmid: u32) -> Result<Config, Error> {
        let c: HashMap<String, serde_json::Value> = self.get(&format!("/nodes/{node}/qemu/{vmid}/config")).await?;
        let on = |k: &str| c.get(k).is_some_and(|v| v.as_u64() == Some(1) || v.as_str() == Some("1"));
        let disk = |k: &str| ["scsi", "virtio", "sata", "ide", "unused"].iter().any(|p| k.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())));
        let mut disks: Vec<String> = c.iter().filter(|(k, _)| disk(k)).filter_map(|(k, v)| Some((k, v.as_str()?))).filter(|(_, v)| !v.contains("media=cdrom")).filter_map(|(k, v)| Some(format!("{k} on {}", v.split_once(':')?.0))).collect();
        disks.sort();
        Ok(Config { name: c.get("name").and_then(|n| n.as_str()).unwrap_or_default().into(), macs: macs(&c), disks, protected: on("protection"), template: on("template") })
    }

    /// Deletes a machine that is off, with its disks, and takes it out of backup jobs. Its
    /// backups stay.
    pub async fn delete(&self, node: &str, vmid: u32) -> Result<(), Error> {
        self.ask(reqwest::Method::DELETE, node, &format!("qemu/{vmid}?purge=1"), &[], 900).await
    }

    /// The MAC address of the first network card of a machine.
    pub async fn mac(&self, node: &str, vmid: u32) -> Result<String, Error> {
        let config: HashMap<String, serde_json::Value> = self.get(&format!("/nodes/{node}/qemu/{vmid}/config")).await?;
        config.get("net0").and_then(mac_in).ok_or_else(|| Error::Refused("The machine has no network card.".into()))
    }

    /// Reads something about the node.
    pub(crate) async fn ask_now<T: DeserializeOwned>(&self, node: &str, path: &str) -> Result<T, Error> {
        self.get(&format!("/nodes/{node}/{path}")).await
    }

    /// Starts something that Proxmox does as a task on the node, and waits until it is done, for
    /// that many seconds at most.
    pub(crate) async fn ask(&self, method: reqwest::Method, node: &str, path: &str, form: &[(&str, String)], limit: u64) -> Result<(), Error> {
        let mut req = self.http.request(method, format!("{}/nodes/{node}/{path}", self.way().base));
        if !form.is_empty() {
            req = req.form(form);
        }
        // (settings are made at once, without a task)
        let task: serde_json::Value = self.send(req).await?;
        let Some(task) = task.as_str().filter(|t| t.starts_with("UPID:")) else { return Ok(()) };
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

    /// Whether no machine or container of the server or its whole cluster has this number.
    pub async fn is_free(&self, vmid: u32) -> Result<bool, Error> {
        match self.get::<serde_json::Value>(&format!("/cluster/nextid?vmid={vmid}")).await {
            Ok(_) => Ok(true),
            Err(Error::Refused(why)) if why.starts_with("400") => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// A number for a new machine.
    pub async fn free_number(&self) -> Result<u32, Error> {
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
        let nodes: Vec<&Resource> = all.iter().filter(|x| x.r#type == "node").collect();
        let mut out = vec![];
        for n in nodes.iter().filter(|n| n.status == "online") {
            let node = &n.node;
            let stores: Vec<StorageInfo> = self.get(&format!("/nodes/{node}/storage?enabled=1")).await?;
            let stores: Vec<&StorageInfo> = stores.iter().filter(|s| s.active == 1 && s.enabled == 1).collect();
            // (Proxmox 9.2 split "images" into parts; "vm-vol" is the disks)
            let with = |kinds: &'static [&'static str]| stores.iter().filter(move |s| s.content.split(',').any(|c| kinds.contains(&c.trim())));
            let mut storages: Vec<Storage> = with(&["images", "vm-vol"]).map(|s| Storage { name: s.storage.clone(), free: s.avail, files: matches!(s.r#type.as_str(), "dir" | "nfs" | "cifs") }).collect();
            storages.sort_by_key(|s| std::cmp::Reverse(s.free));
            let mut image_storages: Vec<&&StorageInfo> = with(&["import"]).collect();
            image_storages.sort_by_key(|s| std::cmp::Reverse((s.storage == "local", s.avail)));
            let image_storages = image_storages.iter().map(|s| s.storage.clone()).collect();
            let mut isos = vec![];
            for s in with(&["iso"]) {
                // (a storage that does not answer is no reason to offer nothing)
                isos.extend(self.volumes(node, &s.storage, "iso").await.unwrap_or_default());
            }
            isos.retain(|v| v.to_lowercase().ends_with(".iso"));
            let networks = self.networks(node).await?;
            out.push(Place {
                host: host.into(),
                label: if nodes.len() == 1 { name.into() } else { node.clone() },
                node: node.clone(),
                cpus: n.maxcpu.max(1.0) as u32,
                memory: n.maxmem,
                memory_free: n.maxmem.saturating_sub(n.mem),
                storages,
                own: self.own(node, &networks).await,
                networks,
                image_storages,
                isos,
            });
        }
        out.sort_by_cached_key(|p| p.label.to_lowercase());
        Ok(out)
    }

    /// The address of each node that is on, in the network that its new machines use.
    pub async fn own_addresses(&self) -> Result<Vec<(String, Ipv4Addr)>, Error> {
        let all: Vec<Resource> = self.get("/cluster/resources").await?;
        let mut out = vec![];
        for n in all.iter().filter(|x| x.r#type == "node" && x.status == "online") {
            let networks = self.networks(&n.node).await?;
            out.extend(self.own(&n.node, &networks).await.map(|a| (n.node.clone(), a)));
        }
        Ok(out)
    }

    async fn own(&self, node: &str, networks: &[Network]) -> Option<Ipv4Addr> {
        let first = networks.first()?;
        let kind = if first.vlan.is_some() { "vlan" } else { "any_bridge" };
        let all: Vec<Bridge> = self.get(&format!("/nodes/{node}/network?type={kind}")).await.ok()?;
        let at = |b: &Bridge| match first.vlan {
            None => b.iface == first.bridge,
            Some(v) => b.iface == format!("{}.{v}", first.bridge) || b.on.as_ref() == Some(&first.bridge) && [v.to_string(), format!("\"{v}\"")].contains(&b.vlan.to_string()),
        };
        let b = all.iter().find(|b| at(b))?;
        if let Some(a) = b.address.as_ref().and_then(|a| a.split('/').next()?.parse().ok()) {
            return Some(a);
        }
        // (by DHCP the file has none; then it is the one that the host has for its own name)
        if b.method.as_deref() != Some("dhcp") || first.vlan.is_some() {
            return None;
        }
        let members: Vec<Member> = self.get("/cluster/status").await.ok()?;
        members.iter().find(|m| m.r#type == "node" && m.name == node)?.ip.as_ref()?.parse().ok()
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
        let base = serve(answer).await + "/api2/json";
        Client::with_ways(vec![Way { address: "test".into(), base, typed: true, ..Default::default() }], "crawlspace@pve!app", "secret", Arc::default())
    }

    /// The same for any server. Returns the start of its URLs.
    pub async fn serve(answer: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static) -> String {
        serve_with(move |line, text| {
            let (code, body) = answer(line, text);
            (code, String::new(), body)
        })
        .await
    }

    /// With lines for the head of the answer.
    pub async fn serve_with(answer: impl Fn(&str, &str) -> (u16, String, String) + Send + Sync + 'static) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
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
                    let (code, more, body) = answer(&line, &text);
                    let _ = s.write_all(format!("HTTP/1.1 {code} X\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        base
    }

    #[tokio::test]
    async fn reads_machines() {
        let c = server(|line, text| {
            assert!(text.to_lowercase().contains("authorization: pveapitoken=crawlspace@pve!app=secret"));
            let body = match line {
                "GET /version" => r#"{"data":{"version":"9.3.1","release":"9.3"}}"#,
                "GET /cluster/status" => {
                    r#"{"data":[{"type":"cluster","name":"home","quorate":1,"cluster-id":"c1","nodes":2},
                    {"type":"node","name":"b","online":0,"ip":"10.0.0.2","local":0},{"type":"node","name":"a","online":1,"ip":"10.0.0.1","local":1}]}"#
                }
                "GET /nodes/a/certificates/info" => {
                    r#"{"data":[{"filename":"pve-root-ca.pem","fingerprint":"00:00"},{"filename":"pve-ssl.pem","fingerprint":"AB:CD"}]}"#
                }
                "GET /cluster/resources" => {
                    r#"{"data":[
                    {"type":"node","node":"a","status":"online","mem":10,"maxmem":100,"disk":1,"maxdisk":2},
                    {"type":"node","node":"b","status":"offline"},
                    {"type":"storage","node":"a","storage":"nas","shared":1,"disk":5,"maxdisk":50},
                    {"type":"storage","node":"b","storage":"nas","shared":1,"disk":5,"maxdisk":50},
                    {"type":"storage","node":"a","storage":"local","shared":0,"disk":1,"maxdisk":7},
                    {"type":"qemu","node":"b","vmid":201,"name":"old","status":"unknown","template":0},
                    {"type":"qemu","node":"b","vmid":202,"name":"base","status":"unknown","template":1},
                    {"type":"qemu","node":"a","vmid":101}]}"#
                }
                "GET /nodes/a/qemu" => {
                    r#"{"data":[
                    {"vmid":102,"name":"web","status":"stopped","cpus":2,"maxmem":2048,"uptime":0},
                    {"vmid":"101","name":"Files","status":"running","cpus":4,"maxmem":4096,"uptime":50},
                    {"vmid":103,"name":"desk","status":"running","cpus":2,"maxmem":2048,"uptime":9},
                    {"vmid":900,"name":"base","status":"stopped","template":1}]}"#
                }
                "GET /nodes/a/lxc" => r#"{"data":[{"vmid":"120","name":"dns","status":"running","cpus":1,"maxmem":512,"uptime":9,"cpu":0.5,"mem":9}]}"#,
                "GET /nodes/a/lxc/120/config" => r#"{"data":{"ostype":"debian","cores":1}}"#,
                "GET /nodes/a/lxc/120/interfaces" => r#"{"data":[{"name":"lo","inet":"127.0.0.1/8"},{"name":"eth0","inet":"192.168.1.9/24"}]}"#,
                "GET /nodes/a/qemu/101/agent/network-get-interfaces" => {
                    r#"{"data":{"result":[
                    {"name":"lo","ip-addresses":[{"ip-address":"127.0.0.1","ip-address-type":"ipv4","prefix":8}]},
                    {"name":"docker0","ip-addresses":[{"ip-address":"172.17.0.1","ip-address-type":"ipv4","prefix":16}]},
                    {"name":"sit0"},
                    {"name":"eth0","ip-addresses":[{"ip-address":"fe80::1","ip-address-type":"ipv6","prefix":64},{"ip-address":"192.168.1.31","ip-address-type":"ipv4","prefix":24}]}]}}"#
                }
                "GET /nodes/a/qemu/101/agent/get-osinfo" => r#"{"data":{"result":{"id":"ubuntu","name":"Ubuntu","pretty-name":"Ubuntu 26.04 LTS"}}}"#,
                "GET /nodes/a/qemu/103/agent/network-get-interfaces" => return (500, r#"{"data":null}"#.into()),
                "GET /nodes/a/qemu/103/config" => r#"{"data":{"ostype":"win11"}}"#,
                other => panic!("{other}"),
            };
            (200, body.into())
        })
        .await;
        let r = c.read().await.unwrap();
        assert_eq!((r.version.as_str(), r.cluster.as_str(), r.id.as_str(), r.no_majority), ("9.3.1", "home", "c1", false));
        let a = &r.nodes[0];
        assert_eq!((a.name.as_str(), a.online, a.memory_used, a.memory, a.storage_used, a.storage), ("a", true, 10, 100, 6, 57));
        assert!(!r.nodes[1].online);
        // DNS does not know the hosts of this cluster, only the name that was typed for one
        assert_eq!(r.peers.iter().map(|p| (p.name.as_str(), p.address.as_str())).collect::<Vec<_>>(), [("a", "test")]);
        assert_eq!(r.machines.iter().map(|m| (m.name.as_str(), m.away)).collect::<Vec<_>>(), [("desk", false), ("dns", false), ("Files", false), ("old", true), ("web", false)]);
        assert_eq!(r.machines[0].guest, Guest { system: Some("Windows".into()), windows: true, ..Default::default() });
        let m = &r.machines[1];
        assert_eq!((m.container, m.used, m.guest.system.as_deref(), m.guest.address.as_deref()), (true, Some((0.5, 9)), Some("Debian"), Some("192.168.1.9")));
        let m = &r.machines[2];
        assert_eq!((m.vmid, m.running, m.cpus), (101, true, 4));
        assert_eq!(m.guest, Guest { address: Some("192.168.1.31".into()), system: Some("Ubuntu 26.04 LTS".into()), linux: true, windows: false });
        assert!(!r.machines[4].running);
    }

    #[tokio::test]
    async fn a_machine_can_get_a_new_release() {
        let release = std::sync::Arc::new(Mutex::new("24.04.3"));
        let now = release.clone();
        let c = server(move |line, _| {
            let result = if line.ends_with("get-osinfo") { format!(r#"{{"id":"ubuntu","pretty-name":"Ubuntu {} LTS"}}"#, now.lock().unwrap()) } else { "[]".into() };
            (200, format!(r#"{{"data":{{"result":{result}}}}}"#))
        })
        .await;
        assert_eq!(c.guest("a", 7, true, 50).await.system.unwrap(), "Ubuntu 24.04.3 LTS");
        *release.lock().unwrap() = "26.04.1";
        // not at every reading, but when it is known that something changed, and after a restart
        assert_eq!(c.guest("a", 7, true, 60).await.system.unwrap(), "Ubuntu 24.04.3 LTS");
        c.ask_again(7);
        assert_eq!(c.guest("a", 7, true, 70).await.system.unwrap(), "Ubuntu 26.04.1 LTS");
        *release.lock().unwrap() = "28.04";
        assert_eq!(c.guest("a", 7, true, 5).await.system.unwrap(), "Ubuntu 28.04 LTS");
    }

    #[tokio::test]
    async fn reads_what_a_node_offers() {
        let c = server(|line, _| {
            let body = match line {
                "GET /cluster/resources" => r#"[{"type":"node","node":"a","status":"online","mem":10,"maxmem":100,"maxcpu":16},{"type":"node","node":"b","status":"offline"}]"#,
                "GET /nodes/a/storage?enabled=1" => {
                    r#"[{"storage":"local","content":"iso,vztmpl,import","active":1,"enabled":1,"avail":5},
                    {"storage":"small","content":"images,rootdir","active":1,"enabled":1,"avail":7},
                    {"storage":"big","content":"rootdir,vm-vol,import","type":"dir","active":1,"enabled":1,"avail":70},
                    {"storage":"gone","content":"images","active":0,"enabled":1,"avail":700}]"#
                }
                "GET /nodes/a/storage/local/content?content=iso" => r#"[{"volid":"local:iso/debian.iso"},{"volid":"local:iso/tool.img"}]"#,
                "GET /nodes/a/network?type=any_bridge" => r#"[{"iface":"vmbr0","address":"10.0.0.1"},{"iface":"vmbr1"}]"#,
                "GET /nodes/a/network?type=vlan" => r#"[{"iface":"vmbr0.3","address":"10.0.3.1"},{"iface":"servers","vlan-id":"2","vlan-raw-device":"vmbr0","address":"10.0.2.1"}]"#,
                "GET /nodes/a/qemu" => r#"[{"vmid":1,"status":"stopped"},{"vmid":2,"status":"stopped"},{"vmid":3,"status":"stopped"}]"#,
                "GET /nodes/a/qemu/3/config" => r#"{"net0":"virtio=BC:24:11:00:00:01,bridge=vmbr1","cores":2}"#,
                l if l.ends_with("/config") => r#"{"net0":"virtio=X,bridge=vmbr0,tag=2"}"#,
                other => panic!("{other}"),
            };
            (200, format!(r#"{{"data":{body}}}"#))
        })
        .await;
        let p = c.places("proxmox-1", "Attic").await.unwrap();
        assert_eq!(p.len(), 1);
        let p = &p[0];
        // a host of a cluster goes by its own name
        assert_eq!((p.label.as_str(), p.cpus, p.memory_free), ("a", 16, 90));
        assert_eq!(p.storages.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["big", "small"]);
        assert_eq!(p.storages.iter().map(|s| s.files).collect::<Vec<_>>(), [true, false]);
        assert_eq!(p.networks.iter().map(|n| n.label()).collect::<Vec<_>>(), ["vmbr0, VLAN 2", "vmbr1", "vmbr0"]);
        assert_eq!((p.image_storages.join(" "), p.isos.len()), ("local big".into(), 1));
        assert_eq!(c.mac("a", 3).await.unwrap(), "BC:24:11:00:00:01");
        assert!(c.mac("a", 2).await.is_err());
        assert_eq!(p.own, Some([10, 0, 2, 1].into()));
        assert_eq!(c.own_addresses().await.unwrap(), [("a".to_string(), Ipv4Addr::from([10, 0, 2, 1]))]);
        let own = |bridge: &str| Network { bridge: bridge.into(), vlan: None };
        assert_eq!((c.own("a", &[own("vmbr0")]).await, c.own("a", &[own("vmbr1")]).await), (Some([10, 0, 0, 1].into()), None));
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
    async fn another_host_of_the_cluster_takes_over() {
        let c = server(|line, _| {
            let body = match line {
                "GET /version" => r#"{"version":"9.3.1"}"#,
                "GET /cluster/status" => r#"[{"type":"node","name":"b","online":1,"local":1}]"#,
                _ => "[]",
            };
            (200, format!(r#"{{"data":{body}}}"#))
        })
        .await;
        // the first way leads nowhere
        c.ways.lock().unwrap().insert(0, Way { address: "gone".into(), base: "http://127.0.0.1:1/api2/json".into(), typed: true, ..Default::default() });
        let r = c.read().await.unwrap();
        assert_eq!((r.instead.as_str(), c.address().as_str()), ("b", "test"));
    }

    /// A host of a cluster, and whether it answers.
    async fn member(name: &'static str, cluster: &'static str, up: Arc<std::sync::atomic::AtomicBool>, quorate: u8) -> Way {
        let c = server(move |line, _| {
            let body = match line {
                "GET /version" => r#"{"version":"9.3.1"}"#.to_string(),
                "GET /cluster/status" => format!(r#"[{{"type":"cluster","name":"{cluster}","quorate":{quorate}}},{{"type":"node","name":"no-dns-a","online":1,"local":{}}},{{"type":"node","name":"no-dns-b","online":1,"local":{}}}]"#, (name == "no-dns-a") as u8, (name == "no-dns-b") as u8),
                _ => "[]".into(),
            };
            (if up.load(Ordering::Relaxed) { 200 } else { 595 }, format!(r#"{{"data":{body}}}"#))
        })
        .await;
        let base = c.way().base;
        Way { address: format!("{name}-{cluster}"), base, typed: true, ..Default::default() }
    }

    #[tokio::test]
    async fn the_order_of_the_hosts_counts() {
        let on = |b| Arc::new(std::sync::atomic::AtomicBool::new(b));
        let (one, two) = (on(true), on(true));
        let ways = vec![member("no-dns-a", "home", one.clone(), 1).await, member("no-dns-a", "other", on(true), 1).await, member("no-dns-b", "home", two.clone(), 1).await];
        let c = Client::with_ways(ways, "x", "y", Arc::default());
        assert_eq!(c.read().await.unwrap().instead, "");
        // the first one is off: the second is of another cluster, though its hosts have the same names
        one.store(false, Ordering::Relaxed);
        let r = c.read().await.unwrap();
        assert_eq!((r.instead.as_str(), c.address().as_str()), ("no-dns-b", "no-dns-b-home"));
        assert_eq!(r.ways.iter().map(|w| (w.node.as_str(), w.used, w.foreign)).collect::<Vec<_>>(), [("no-dns-a", false, false), ("", false, true), ("no-dns-b", true, false)]);
        // it is still off, and then it is back
        c.look_around().await;
        assert_eq!(c.address(), "no-dns-b-home");
        one.store(true, Ordering::Relaxed);
        c.look_around().await;
        assert_eq!(c.address(), "no-dns-b-home", "not asked again so soon");
        *c.looked.lock().unwrap() = None;
        c.look_around().await;
        assert_eq!(c.address(), "no-dns-a-home");
        // with all of them off it says so, and stays
        one.store(false, Ordering::Relaxed);
        two.store(false, Ordering::Relaxed);
        assert_eq!(c.read().await, Err(Error::NoAnswer));
        assert_eq!(c.address(), "no-dns-a-home");
    }

    #[tokio::test]
    async fn a_host_that_is_not_ready_waits() {
        let on = || Arc::new(std::sync::atomic::AtomicBool::new(true));
        let c = Client::with_ways(vec![member("no-dns-a", "home", on(), 0).await, member("no-dns-b", "home", on(), 1).await], "x", "y", Arc::default());
        c.now.store(1, Ordering::Relaxed);
        c.read().await.unwrap();
        c.look_around().await;
        assert_eq!(c.address(), "no-dns-b-home");
    }

    #[tokio::test]
    async fn hosts_go_by_their_names_in_dns() {
        assert_eq!(dns_name("localhost", "pve1.invalid").await.as_deref(), Some("localhost"));
        assert_eq!(dns_name("no such host", "pve1.invalid").await, None);
    }

    #[test]
    fn peers_and_their_certificates_are_used() {
        let pins: Arc<Mutex<PinState>> = Arc::default();
        pins.lock().unwrap().pinned.insert("10.0.0.1".into(), "mine".into());
        let peer = |n: &str, f: &str| Peer { name: n.into(), address: format!("10.0.0.{n}"), fingerprint: f.into() };
        let to = Connection { address: "10.0.0.1".into(), peers: vec![peer("1", "other"), peer("2", "two")], ..Default::default() };
        let c = Client::new(&to, "y", pins.clone());
        assert_eq!(c.ways.lock().unwrap().iter().map(|w| w.address.clone()).collect::<Vec<_>>(), ["10.0.0.1", "10.0.0.2"]);
        // nobody changes the pin of the host in use from the side
        assert_eq!(pins.lock().unwrap().pinned["10.0.0.1"], "mine");
        assert_eq!(pins.lock().unwrap().pinned["10.0.0.2"], "two");
        c.now.store(1, Ordering::Relaxed);
        c.use_peers(vec![peer("1", "renewed"), peer("3", "three"), peer("2", "two")]);
        assert_eq!((c.address().as_str(), pins.lock().unwrap().pinned["10.0.0.1"].as_str()), ("10.0.0.2", "renewed"));
    }

    #[tokio::test]
    async fn errors_are_told_apart() {
        for (code, want) in [(401, Error::TokenRefused), (403, Error::NotAllowed), (595, Error::NoAnswer)] {
            assert_eq!(server(move |_, _| (code, String::new())).await.read().await, Err(want));
        }
        let c = Client::with_ways(vec![Way { address: "test".into(), base: "http://127.0.0.1:1/api2/json".into(), typed: true, ..Default::default() }], "x", "y", Arc::default());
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
            let c = Client::new(&Connection { address: format!("127.0.0.1:{port}"), ..Default::default() }, "secret", pins.clone());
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
