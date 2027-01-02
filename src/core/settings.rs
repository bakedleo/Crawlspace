//! The settings file (%AppData%\Crawlspace\settings.json). Secrets are encrypted for the Windows
//! account by the app; this module only holds the shape, the defaults and the file handling.

use crate::core::appearance::Appearance;
use crate::core::create::Setup;
use crate::core::pattern::Pattern;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    /// Never changes; also when the name or the address does.
    pub id: String,
    pub name: String,
    /// Host or host:port. Of a cluster, the host that is used first.
    pub address: String,
    /// Such as crawlspace@pve!app-1a2b
    pub token_id: String,
    /// Encrypted, base64.
    pub token_secret_enc: String,
    /// SHA-256 of the certificate seen at first contact, hex.
    pub fingerprint: String,
    /// The hosts that Crawlspace found in its cluster, to use when this one is off.
    pub peers: Vec<Peer>,
    /// The hosts that the user put in order, the first one too. Empty: only `address` is known, as
    /// in the settings of 0.9.1 and before.
    pub hosts: Vec<Peer>,
    /// The name of its cluster, as read last. Empty for a server of its own.
    pub cluster: String,
}

impl Connection {
    /// The hosts that the user typed, the one to use first at the start.
    pub fn order(&self) -> Vec<Peer> {
        // (an older version writes only the address)
        match self.hosts.first() {
            Some(h) if h.address == self.address => self.hosts.clone(),
            _ => vec![Peer { name: String::new(), address: self.address.clone(), fingerprint: self.fingerprint.clone() }],
        }
    }

    pub fn set_order(&mut self, hosts: Vec<Peer>) {
        if let Some(first) = hosts.first() {
            self.address = first.address.clone();
            self.fingerprint = first.fingerprint.clone();
            self.hosts = hosts;
        }
    }

    /// All hosts in the order in which they are used: the user's, then the others of the cluster.
    pub fn all_hosts(&self) -> Vec<Peer> {
        let mut all = self.order();
        for p in &self.peers {
            if !all.iter().any(|h| h.is(p)) {
                all.push(p.clone());
            }
        }
        all
    }

    /// Puts other hosts in, from top to bottom. What is known of the old ones stays, and when none
    /// of them is left, this is another server.
    pub fn put_hosts(&mut self, addresses: &[String]) {
        let old = self.all_hosts();
        let known = |a: &String| old.iter().find(|h| &h.address == a).cloned();
        if !addresses.iter().any(|a| known(a).is_some()) {
            self.peers.clear();
            self.cluster.clear();
        }
        self.set_order(addresses.iter().map(|a| known(a).unwrap_or_else(|| Peer { address: a.clone(), ..Default::default() })).collect());
    }

    /// The next certificate of this host is the right one.
    pub fn forget_certificate(&mut self, address: &str) {
        let mut hosts = self.order();
        hosts.iter_mut().chain(&mut self.peers).filter(|h| h.address == address).for_each(|h| h.fingerprint.clear());
        self.set_order(hosts);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Peer {
    pub name: String,
    pub address: String,
    pub fingerprint: String,
}

impl Peer {
    /// The address without the port.
    pub fn host(&self) -> &str {
        self.address.split(':').next().unwrap_or_default()
    }

    /// Whether both are the same host. The name is empty until it is known.
    pub fn is(&self, other: &Peer) -> bool {
        self.host() == other.host() || !self.name.is_empty() && self.name == other.name
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Unifi {
    pub address: String,
    pub user: String,
    /// Encrypted, base64.
    pub password_enc: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Server {
    pub name: String,
    pub address: String,
}

/// A TrueNAS that is connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Truenas {
    pub address: String,
    pub user: String,
    /// Its API key, encrypted, base64.
    pub key_enc: String,
    /// The app made the key, so it takes it back when the connection is removed.
    pub key_ours: bool,
    pub fingerprint: String,
}

/// A share of a NAS that some server mounts, to pick it for the next one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct NasShare {
    pub server: String,
    pub path: String,
    /// It is mounted at /mnt/name.
    pub name: String,
}

/// The one schedule of all snapshots and backups: snapshots on the hour, backups of datasets 15
/// minutes later, and those of machines 30 minutes later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Night {
    pub hour: u32,
    /// For how long they are kept.
    pub days: u32,
    /// A new dataset gets nightly snapshots.
    pub datasets: bool,
    /// A new machine gets a nightly backup, if there is a storage for it.
    pub machines: bool,
    /// The day of the month on which all pools are scrubbed at 06:00. 0: never. None: as it is set
    /// on each TrueNAS.
    pub scrub: Option<u32>,
}

impl Default for Night {
    fn default() -> Night {
        Night { hour: 2, days: 30, datasets: true, machines: true, scrub: None }
    }
}

/// A new machine that did not get through all steps. Something of it may be there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Unfinished {
    pub connection: String,
    pub name: String,
    /// What belongs to it is found by this.
    pub mac: String,
    pub ip: String,
    pub dns: String,
}

/// A change of the shares of a dataset, written down until it is done or undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenChange {
    /// The TrueNAS, and the path there.
    pub nas: String,
    pub path: String,
    /// The NFS shares of this path before.
    pub shares: Vec<crate::core::nas::Nfs>,
    /// What is taken out of fstab: the server as user@host, the folder and the lines.
    pub lines: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The file is there but could not be read, so it is left alone.
    #[serde(skip)]
    pub unread: bool,
    pub connections: Vec<Connection>,
    /// The user of the Ubuntu servers, for SSH.
    pub ssh_user: String,
    /// The file name in .ssh of the key that the user imported, while it is the one to use.
    pub key: String,
    /// Names in DNS typed by hand, by "id of the server or cluster/number of the machine".
    pub addresses: std::collections::BTreeMap<String, String>,
    /// The storage picked last for a new machine, by Place::key.
    pub storages: std::collections::BTreeMap<String, String>,
    /// Ubuntu servers that are not on Proxmox.
    pub servers: Vec<Server>,
    pub unfinished: Vec<Unfinished>,
    /// The NAS of the last share that was mounted.
    pub nas: String,
    pub shares: Vec<NasShare>,
    /// What each server had in fstab, also after it was taken out.
    pub kept: Vec<crate::core::moves::Kept>,
    /// Updates without a snapshot before.
    pub no_snapshots: bool,
    /// How machines are named.
    pub names: Pattern,
    /// The user wrote them down. Else they follow the default.
    pub names_typed: bool,
    /// Where the addresses for new machines start, by Place::key, if the user typed it. None: no
    /// address is suggested. Else they start right after the one of the host.
    pub first_ips: std::collections::BTreeMap<String, Option<std::net::Ipv4Addr>>,
    /// Optional, for the reservations and DNS names of new machines.
    pub unifi: Option<Unifi>,
    pub truenas: Vec<Truenas>,
    pub open_change: Option<OpenChange>,
    pub warn: crate::core::watch::Warn,
    /// How many days to keep the versions from before permissions change, 30 if the user did not pick.
    /// 0: for good.
    pub keep_versions: Option<u32>,
    pub weekly: crate::core::weekly::Weekly,
    pub night: Night,
    /// After how many days the activity is cleared, 90 if the user did not pick. 0: never.
    pub clear_after: Option<u32>,
    /// What was told already, by Item::key.
    pub warned: Vec<String>,
    /// What of it the user wants to hear no more of until it gets worse.
    pub dismissed: Vec<crate::core::watch::Dismissed>,
    /// The dismissed alerts of TrueNAS servers that are in there already, as "TrueNAS id".
    pub taken_alerts: Vec<String>,
    /// Backups that the user stopped, which the servers count as failed (core/backups.rs).
    pub stopped: Vec<String>,
    /// The Ubuntu servers that this PC's key opened, as user@host. Only these are asked in the
    /// background.
    pub known_servers: Vec<String>,
    /// The last number that a new person of the TrueNAS servers got.
    pub last_number: i64,
    /// The same for a new group.
    pub last_group: i64,
    /// Those of deleted ones that may be given again.
    pub freed: Vec<i64>,
    /// Whom the last reset of permissions was for, by name: 1 may read, 2 also change. It is only
    /// offered again, and never given to anybody by itself.
    pub usual: std::collections::BTreeMap<String, i32>,
    /// What every new Ubuntu server gets.
    pub setup: Setup,
    pub appearance: Appearance,
    /// How each list is sorted and grouped, by the key of the list.
    pub lists: std::collections::BTreeMap<String, crate::core::table::Saved>,
    pub updates: Updates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdateMode {
    #[default]
    Automatic,
    Notify,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    PreRelease,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Updates {
    pub mode: UpdateMode,
    pub channel: UpdateChannel,
    /// Versions that failed to start once; never installed again automatically.
    pub bad_versions: Vec<String>,
}

/// Says in the file what it is.
const FILE: &str = "crawlspaceSettings";

impl Settings {
    pub fn version_days(&self) -> u32 {
        self.keep_versions.unwrap_or(30)
    }

    /// For a file of the user's: everything but what only this PC may have, or can use.
    pub fn to_file(&self) -> String {
        let mut s = self.clone();
        s.connections.iter_mut().for_each(|c| c.token_secret_enc.clear());
        s.truenas.iter_mut().for_each(|t| t.key_enc.clear());
        s.unifi.iter_mut().for_each(|u| u.password_enc.clear());
        // (what is under way or was told belongs to this PC)
        s.key.clear();
        s.unfinished.clear();
        s.open_change = None;
        s.warned.clear();
        s.dismissed.clear();
        s.taken_alerts.clear();
        s.stopped.clear();
        s.weekly.done.clear();
        let mut v = serde_json::to_value(&s).unwrap_or_default();
        v[FILE] = crate::VERSION.into();
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// The settings in such a file. Connections that are here already keep their secrets, if the
    /// file means the same server and the same user.
    pub fn from_file(&self, text: &str) -> Result<Settings, String> {
        let wrong = || "This file does not have settings of Crawlspace.".to_string();
        let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| wrong())?;
        if !v[FILE].is_string() {
            return Err(wrong());
        }
        let mut s = serde_json::from_value::<Settings>(v).map_err(|e| {
            log::warn!("settings file: {e}");
            "Something in this file is not right, so nothing was loaded.".to_string()
        })?;
        for c in &mut s.connections {
            let same = self.connections.iter().find(|o| o.address == c.address && o.token_id == c.token_id);
            c.token_secret_enc = same.map(|o| o.token_secret_enc.clone()).unwrap_or_default();
            c.fingerprint = same.map(|o| o.fingerprint.clone()).unwrap_or_default();
            c.peers = same.map(|o| o.peers.clone()).unwrap_or_default();
            c.cluster = same.map(|o| o.cluster.clone()).unwrap_or_default();
            // (the token that is here goes only to hosts that are known here)
            let here = same.map(Connection::all_hosts);
            let keep = |h: &Peer| match &here {
                Some(all) => all.iter().find(|o| o.address == h.address).cloned(),
                None => Some(Peer { fingerprint: String::new(), ..h.clone() }),
            };
            c.hosts = c.hosts.iter().filter_map(keep).collect();
        }
        for t in &mut s.truenas {
            let same = self.truenas.iter().find(|o| o.address == t.address && o.user == t.user);
            t.key_enc = same.map(|o| o.key_enc.clone()).unwrap_or_default();
            t.fingerprint = same.map(|o| o.fingerprint.clone()).unwrap_or_default();
            t.key_ours = same.is_some_and(|o| o.key_ours);
        }
        if let Some(u) = &mut s.unifi {
            let same = self.unifi.as_ref().filter(|o| o.address == u.address && o.user == u.user);
            u.password_enc = same.map(|o| o.password_enc.clone()).unwrap_or_default();
            u.fingerprint = same.map(|o| o.fingerprint.clone()).unwrap_or_default();
        }
        (s.key, s.unfinished, s.open_change, s.warned) = (self.key.clone(), self.unfinished.clone(), self.open_change.clone(), self.warned.clone());
        (s.dismissed, s.taken_alerts) = (self.dismissed.clone(), self.taken_alerts.clone());
        // (not right away for a time that passed on the other PC)
        s.weekly.last = s.weekly.last.max(chrono::Utc::now().timestamp());
        Ok(s.without_ips().with_names())
    }

    /// Nothing that was known of a TrueNAS counts for another one that gets its name later.
    pub fn forget_nas(&mut self, address: &str) {
        let host = |a: &str| a.split(':').next().unwrap_or_default().to_lowercase();
        let gone = host(address);
        self.truenas.retain(|t| t.address != address);
        self.shares.retain(|s| host(&s.server) != gone);
        self.open_change = self.open_change.take().filter(|c| c.nas != address);
        let short = gone.split('.').next().unwrap_or_default().to_string();
        self.warned.retain(|k| !k.starts_with(&format!("space {gone} ")) && !k.starts_with(&format!("space {short} ")) && !k.starts_with(&format!("copy {short} ")));
        self.dismissed.retain(|d| !["space", "drive", "pool", "files", "alert", "copy"].iter().any(|w| d.key.starts_with(&format!("{w} {short} "))));
        self.taken_alerts.retain(|t| !t.starts_with(&format!("{short} ")));
    }

    /// Reads the file. One that can't be read is kept beside the new one as settings.bad.json.
    pub fn load(path: &Path) -> Settings {
        let mut read = std::fs::read_to_string(path);
        for _ in 0..10 {
            if !read.as_ref().is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound && e.kind() != std::io::ErrorKind::InvalidData) {
                break;
            }
            // (another program may have it open for a moment)
            std::thread::sleep(std::time::Duration::from_millis(200));
            read = std::fs::read_to_string(path);
        }
        let text = match read {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) => {
                // (all keys are in it, so it is not written over)
                log::error!("settings file not read: {e}");
                return Settings { unread: true, ..Settings::default() };
            }
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(s) => s.without_ips().with_names(),
            Err(e) => {
                log::error!("settings file: {e}");
                let _ = std::fs::rename(path, path.with_file_name("settings.bad.json"));
                Settings::default()
            }
        }
    }

    /// Earlier versions could go to IP addresses. A connection keeps its one until it is edited.
    fn without_ips(mut self) -> Settings {
        self.addresses.retain(|_, a| !is_ip(a));
        self.servers.retain(|s| !is_ip(&s.address));
        self.connections.iter_mut().for_each(|c| c.peers.retain(|p| !is_ip(&p.address)));
        self
    }

    /// The default of earlier versions, never touched, becomes the one of now.
    fn with_names(mut self) -> Settings {
        if !self.names_typed && self.names == Pattern::same() {
            self.names = Pattern::default();
        }
        self
    }

    /// Writes the file whole or not at all.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if self.unread {
            return Err(std::io::Error::other("the settings file could not be read at the start"));
        }
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&new, path)
    }

    /// An id that no connection has yet.
    pub fn free_id(&self) -> String {
        (1..).map(|n| format!("proxmox-{n}")).find(|id| self.connections.iter().all(|c| &c.id != id)).unwrap()
    }
}

/// An IP address, or what looks like a part of one.
pub fn is_ip(host: &str) -> bool {
    host.contains(':') && host.matches(':').count() > 1 || host.split(':').next().unwrap_or_default().chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The DNS name as typed, without https://, a path or spaces. Port 8006 is left out.
pub fn clean_address(typed: &str) -> Result<String, &'static str> {
    let a = typed.trim();
    let a = a.strip_prefix("https://").or_else(|| a.strip_prefix("http://")).unwrap_or(a);
    let a = a.split(['/', '?', '#']).next().unwrap_or("").trim_end_matches('.');
    let a = a.strip_suffix(":8006").unwrap_or(a);
    let (host, port) = a.split_once(':').unwrap_or((a, "8006"));
    if host.is_empty() {
        return Err("Type the server's DNS name, such as pve1.lan.");
    }
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') || host.starts_with('-') || port.parse::<u16>().map_or(true, |p| p == 0) {
        return Err("This DNS name does not look right. Use one like pve1.lan.");
    }
    if is_ip(host) {
        return Err("Type the server's DNS name, such as pve1.lan, instead of an IP address.");
    }
    Ok(a.to_lowercase())
}

/// Takes apart the line the Proxmox command shows: "user@realm!name=secret".
pub fn split_token(pasted: &str) -> Result<(String, String), &'static str> {
    const WRONG: &str = "This is not a whole token. Copy the line that starts with crawlspace@pve.";
    let t = pasted.trim();
    let t = t.strip_prefix("Token:").unwrap_or(t).trim();
    let (id, secret) = t.split_once('=').ok_or(WRONG)?;
    let ok_id = id.split_once('!').is_some_and(|(user, name)| user.contains('@') && !name.is_empty()) && id.chars().all(|c| c.is_ascii_alphanumeric() || "@!._-".contains(c));
    let ok_secret = secret.len() == 36 && secret.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if ok_id && ok_secret {
        Ok((id.into(), secret.into()))
    } else {
        Err(WRONG)
    }
}

/// What the token may do, by what the app does with it. All of it is asked for at once, also for
/// what comes later. Not in it: users, rights, the settings of hosts and storages, and running
/// anything inside a machine.
const RIGHTS: [(&str, &str); 6] = [
    ("see your machines", "VM.Audit VM.GuestAgent.Audit Sys.Audit Datastore.Audit"),
    ("start and stop machines", "VM.PowerMgmt"),
    (
        "create machines",
        "VM.Allocate VM.Config.Disk VM.Config.CDROM VM.Config.CPU VM.Config.Memory VM.Config.Network VM.Config.HWType VM.Config.Options \
         VM.Config.Cloudinit Datastore.AllocateSpace Datastore.AllocateTemplate Sys.AccessNetwork SDN.Use",
    ),
    ("take snapshots", "VM.Snapshot VM.Snapshot.Rollback"),
    ("back up machines", "VM.Backup"),
    ("move machines to another host", "VM.Migrate"),
];

/// What the app can't do with a token that has only these rights.
pub fn lacking(rights: &[String]) -> Vec<&'static str> {
    RIGHTS.iter().filter(|(_, all)| all.split_whitespace().any(|r| !rights.iter().any(|x| x == r))).map(|(what, _)| *what).collect()
}

/// The few things that Proxmox lets only root do: which processors a machine runs on, the nightly
/// backup of a machine, stopping a backup that Proxmox started itself, and the updates of the host itself. The app's key for the Proxmox server
/// starts this script, whatever it asks for, and the script takes nothing but these requests.
/// It is kept in /etc/pve, which all hosts of a cluster share, as they share the keys of root and
/// the tokens: running the command on one host is enough.
/// (No single quotes in it: the command puts each line in a pair.)
const AFFINITY_SCRIPT: &str = r#"#!/bin/bash
# Made by Crawlspace. Sets on which processors a machine runs, sets up its nightly backup, stops
# a backup, and installs the updates of this host. Nothing else.
export LC_ALL=C DEBIAN_FRONTEND=noninteractive
ask=$SSH_ORIGINAL_COMMAND
no() { echo "$2" >&2; exit "$1"; }
machine() { f=$(echo /etc/pve/nodes/*/qemu-server/$id.conf); [ -f "$f" ] || no 3 "no machine $id"; node=${f#/etc/pve/nodes/}; node=${node%%/*}; }
if [[ "$ask" =~ ^affinity\ ([1-9][0-9]{2,8})\ ([0-9][0-9,-]{0,199}|all)$ ]]; then
  id=${BASH_REMATCH[1]}; cpus=${BASH_REMATCH[2]}
  machine
  set -- --affinity "$cpus"; [ "$cpus" = all ] && set -- --delete affinity
  exec pvesh set "/nodes/$node/qemu/$id/config" "$@"
elif [[ "$ask" =~ ^backup\ ([1-9][0-9]{2,8})\ off$ ]]; then
  exec pvesh delete "/cluster/backup/crawlspace-${BASH_REMATCH[1]}"
elif [[ "$ask" =~ ^backup\ ([1-9][0-9]{2,8})\ on\ ([A-Za-z][A-Za-z0-9_.-]{0,99})(\ ([01][0-9]|2[0-3]):([0-5][0-9])\ ([1-9][0-9]{0,3}))?$ ]]; then
  id=${BASH_REMATCH[1]}; store=${BASH_REMATCH[2]}; at=03:00; days=30
  [ -n "${BASH_REMATCH[3]}" ] && at=${BASH_REMATCH[4]}:${BASH_REMATCH[5]} && days=${BASH_REMATCH[6]}
  machine
  pvesh get "/cluster/backup/crawlspace-$id" >/dev/null 2>&1 && pvesh delete "/cluster/backup/crawlspace-$id"
  exec pvesh create /cluster/backup --id "crawlspace-$id" --vmid "$id" --storage "$store" --schedule "$at" --mode snapshot --compress zstd --prune-backups "keep-daily=$days" --enabled 1 --comment "Made by Crawlspace"
elif [[ "$ask" =~ ^stop\ (UPID:([A-Za-z0-9-]{1,63}):[0-9A-F]{8}:[0-9A-F]{8,16}:[0-9A-F]{8}:vzdump:[0-9]{0,9}:[A-Za-z0-9@!._-]{3,128}:)$ ]]; then
  exec pvesh delete "/nodes/${BASH_REMATCH[2]}/tasks/${BASH_REMATCH[1]}"
elif [[ "$ask" =~ ^unlock\ ([1-9][0-9]{2,8})$ ]]; then
  # (what a backup that was stopped can leave behind, and only when none runs here)
  id=${BASH_REMATCH[1]}
  machine
  [ "$(sed -n "/^\[/q; s/^lock: *//p" "$f")" = backup ] || exit 0
  [ "$node" = "$(hostname)" ] || no 3 "machine $id is on $node"
  pgrep -f "^(task UPID:.*:vzdump:|.*/vzdump )" >/dev/null && no 3 "a backup is running"
  exec qm unlock "$id"
elif [ "$ask" = version ]; then
  echo crawlspace=4 >&2
elif [ "$ask" = updates ]; then
  apt-get update -q >/dev/null 2>&1
  apt-get -s dist-upgrade 2>/dev/null | sed -nE "s/^Inst ([^ ]+) .*\(([^ ]+) .*/new=\1 \2/p"
  last=$(ls /boot/vmlinuz-* 2>/dev/null | sed "s/.*vmlinuz-//" | sort -V | tail -n 1)
  [ -n "$last" ] && [ "$last" != "$(uname -r)" ] && echo restart=1
  echo updates=1
elif [ "$ask" = upgrade ]; then
  exec systemd-run --quiet --collect --wait --pipe --unit=crawlspace-upgrade -E DEBIAN_FRONTEND=noninteractive -E LC_ALL=C apt-get -y -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold -o DPkg::Lock::Timeout=300 dist-upgrade </dev/null
else
  no 2 "not allowed"
fi"#;

/// The command for the Proxmox shell. It makes (or updates) a role and a user, lets `key` (one
/// line of a public key) set processor affinity, and with a `suffix` it makes
/// a new token with that in its name, and shows it as one line to copy.
pub fn proxmox_command(suffix: Option<&str>, key: &str) -> String {
    let rights = RIGHTS.iter().flat_map(|(_, r)| r.split_whitespace()).collect::<Vec<_>>().join(",");
    let script = AFFINITY_SCRIPT.lines().map(|l| format!("'{l}'")).collect::<Vec<_>>().join(" ");
    let key = key.trim().replace('\'', "");
    // the part that is the key itself, without its kind and comment
    let bare = key.split_whitespace().nth(1).unwrap_or(&key).to_string();
    let end = match suffix {
        Some(s) => format!(
            "pveum user token add crawlspace@pve app-{s} --privsep 0 --output-format json | \
             perl -MJSON -0ne '$t = decode_json($_); print qq(\\n), $t->{{q(full-tokenid)}}, q(=), $t->{{value}}, qq(\\n\\n)'"
        ),
        None => "echo Done.".into(),
    };
    format!(
        "pveum role add Crawlspace --privs \"{rights}\" 2>/dev/null || pveum role modify Crawlspace --privs \"{rights}\"; \
         pveum user add crawlspace@pve 2>/dev/null; \
         printf '%s\\n' {script} > /etc/pve/priv/crawlspace-affinity; \
         mkdir -p -m 700 /root/.ssh; grep -qsF '{bare}' /root/.ssh/authorized_keys || \
         printf '\\n%s\\n' 'restrict,command=\"bash /etc/pve/priv/crawlspace-affinity\" {key}' >> /root/.ssh/authorized_keys; \
         pveum acl modify / --users crawlspace@pve --roles Crawlspace && {end}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_no_secrets() {
        let c = Connection { id: "a".into(), address: "pve.lan".into(), token_id: "t@pve!x".into(), token_secret_enc: "S3CRET".into(), fingerprint: "ab".into(), ..Default::default() };
        let t = Truenas { address: "nas.lan".into(), user: "admin".into(), key_enc: "S3CRET".into(), key_ours: true, fingerprint: "cd".into() };
        let u = Unifi { address: "unifi.lan".into(), user: "x".into(), password_enc: "S3CRET".into(), ..Default::default() };
        let here = Settings { connections: vec![c.clone()], truenas: vec![t.clone()], unifi: Some(u), key: "mine".into(), ssh_user: "alex".into(), ..Default::default() };
        let text = here.to_file();
        assert!(!text.contains("S3CRET") && !text.contains("mine") && text.contains("alex"));
        // here it all works again, and on another PC the secrets are missing
        let again = here.from_file(&text).unwrap();
        assert_eq!((&again.connections, &again.truenas, &again.unifi, &again.key), (&here.connections, &here.truenas, &here.unifi, &here.key));
        let other = Settings::default().from_file(&text).unwrap();
        assert!(other.connections[0].token_secret_enc.is_empty() && other.ssh_user == "alex");
        // (a file that names another server gets nothing of this one)
        let moved = here.from_file(&text.replace("nas.lan", "evil.lan")).unwrap();
        assert!(moved.truenas[0].key_enc.is_empty() && !moved.truenas[0].key_ours);
        assert!(here.from_file("{}").is_err() && here.from_file("x").is_err());
    }

    #[test]
    fn hosts_in_order() {
        let peer = |n: &str, a: &str, f: &str| Peer { name: n.into(), address: a.into(), fingerprint: f.into() };
        let of = |c: &Connection| c.all_hosts().iter().map(|h| h.address.clone()).collect::<Vec<_>>();
        // as an older version wrote it
        let old = r#"{"id":"a","address":"pve1.lan","tokenSecretEnc":"x","fingerprint":"f1","peers":[{"name":"pve1","address":"pve1.lan","fingerprint":"f1"},{"name":"pve2","address":"pve2.lan","fingerprint":"f2"}]}"#;
        let mut c: Connection = serde_json::from_str(old).unwrap();
        assert_eq!(of(&c), ["pve1.lan", "pve2.lan"]);
        // the other one first: each keeps its certificate
        c.put_hosts(&["pve2.lan".into(), "pve1.lan".into()]);
        assert_eq!((c.address.as_str(), c.fingerprint.as_str(), c.hosts[1].fingerprint.as_str()), ("pve2.lan", "f2", "f1"));
        assert_eq!(of(&c), ["pve2.lan", "pve1.lan"]);
        // a name that DNS has for the same host is not there twice
        c.set_order(vec![peer("pve2", "attic.lan", "f2")]);
        assert_eq!(of(&c), ["attic.lan", "pve1.lan"]);
        c.forget_certificate("pve1.lan");
        assert_eq!((c.peers[0].fingerprint.as_str(), c.fingerprint.as_str()), ("", "f2"));
        // an older version changed the address in between
        c.address = "pve9.lan".into();
        assert_eq!(c.order(), [peer("", "pve9.lan", "f2")]);
        // another server has nothing of this one
        c.put_hosts(&["other.lan".into()]);
        assert_eq!((of(&c), c.fingerprint.as_str()), (vec!["other.lan".to_string()], ""));
    }

    #[test]
    fn a_file_adds_no_host_that_gets_the_token() {
        let mut c = Connection { address: "pve1.lan".into(), token_id: "t@pve!x".into(), token_secret_enc: "S".into(), ..Default::default() };
        c.put_hosts(&["pve1.lan".into(), "pve2.lan".into()]);
        let here = Settings { connections: vec![c], ..Default::default() };
        let read = here.from_file(&here.to_file().replace("pve2.lan", "evil.lan")).unwrap();
        assert_eq!(read.connections[0].all_hosts().len(), 1);
        assert_eq!(here.from_file(&here.to_file()).unwrap().connections, here.connections);
        // on another PC the order stays, and the token is missing anyway
        assert_eq!(Settings::default().from_file(&here.to_file()).unwrap().connections[0].all_hosts().len(), 2);
    }

    #[test]
    fn addresses() {
        assert_eq!(clean_address(" https://pve1.home.arpa:8006/#v1 "), Ok("pve1.home.arpa".into()));
        assert_eq!(clean_address("PVE.lan:443"), Ok("pve.lan:443".into()));
        for bad in ["", "a b", "x:0", "x:99999", "me@host", "-x", "192.168.1.10", "192.168.1.10:8006"] {
            assert!(clean_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn typed_names_stay() {
        let read = |t: &str| serde_json::from_str::<Settings>(t).unwrap().with_names();
        assert_eq!(read("{}").names, Pattern::default());
        assert_eq!(read(r#"{"names":{"proxmox":"*","dns":"*"}}"#).names, Pattern::default());
        assert_eq!(read(r#"{"names":{"proxmox":"*","dns":"*"},"namesTyped":true}"#).names, Pattern::same());
        assert_eq!(read(r#"{"names":{"proxmox":"*","dns":"*.lan"}}"#).names.dns, "*.lan");
        assert_eq!(read(r#"{"firstIps":{"a/b":"10.0.0.1","a/c":null}}"#).first_ips.into_values().collect::<Vec<_>>(), [Some([10, 0, 0, 1].into()), None]);
    }

    #[test]
    fn tokens() {
        let secret = "01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(split_token(&format!(" crawlspace@pve!app-1a2b={secret}\r\n")), Ok(("crawlspace@pve!app-1a2b".into(), secret.into())));
        for bad in ["", secret, "crawlspace@pve!x=short", "nobody=01234567-89ab-cdef-0123-456789abcdef"] {
            assert!(split_token(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn command_shows_the_token_as_one_line() {
        let c = proxmox_command(Some("1a2b"), "ssh-ed25519 AAAAkey crawlspace\n");
        assert!(c.contains("app-1a2b --privsep 0"));
        assert!(c.contains("--privs \"VM.Audit,VM.GuestAgent.Audit,") && c.contains(",SDN.Use,VM.Snapshot,VM.Snapshot.Rollback,VM.Backup,VM.Migrate\""), "{c}");
        assert_eq!(lacking(&["VM.Audit", "VM.GuestAgent.Audit", "Sys.Audit", "Datastore.Audit", "VM.PowerMgmt", "VM.Snapshot"].map(String::from)), ["create machines", "take snapshots", "back up machines", "move machines to another host"]);
        assert!(c.ends_with(r"print qq(\n), $t->{q(full-tokenid)}, q(=), $t->{value}, qq(\n\n)'"), "{c}");
        assert!(!c.contains('\n'));
        let again = proxmox_command(None, "ssh-ed25519 AAAAkey crawlspace\n");
        assert!(again.ends_with("&& echo Done.") && !again.contains("token add"));
    }

    /// Runs the command in a folder of its own, with made-up Proxmox programs.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_command_and_its_script_work() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;
        let dir = std::env::temp_dir().join(format!("crawlspace-command-{}", std::process::id()));
        let d = dir.to_str().unwrap();
        for sub in ["bin", "etc/pve/priv", "etc/pve/nodes/pve2/qemu-server"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("etc/pve/nodes/pve2/qemu-server/104.conf"), "").unwrap();
        for name in ["pveum", "pvesh", "systemd-run", "apt-get", "qm"] {
            let f = dir.join("bin").join(name);
            std::fs::write(&f, format!("#!/bin/bash\necho {name} \"$@\" >> {d}/calls\n")).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let here = |s: &str| s.replace("/root/", &format!("{d}/root/")).replace("/etc/pve", &format!("{d}/etc/pve"));
        let path = format!("{d}/bin:{}", std::env::var("PATH").unwrap());
        // twice: the key must be there once
        for _ in 0..2 {
            Command::new("bash").args(["-c", &here(&proxmox_command(Some("1a2b"), "ssh-ed25519 AAAAkey crawlspace\n"))]).env("PATH", &path).output().unwrap();
        }
        let keys = std::fs::read_to_string(dir.join("root/.ssh/authorized_keys")).unwrap();
        assert_eq!(keys, format!("\nrestrict,command=\"bash {d}/etc/pve/priv/crawlspace-affinity\" ssh-ed25519 AAAAkey crawlspace\n"));
        let ask = |what: &str| {
            let _ = std::fs::remove_file(dir.join("calls"));
            let o = Command::new("bash").arg(dir.join("etc/pve/priv/crawlspace-affinity")).env("PATH", &path).env("SSH_ORIGINAL_COMMAND", what).output().unwrap();
            (o.status.code().unwrap(), std::fs::read_to_string(dir.join("calls")).unwrap_or_default())
        };
        let ok = |args: &str| (0, format!("pvesh set /nodes/pve2/qemu/104/config {args}\n").replace("/etc/pve", &format!("{d}/etc/pve")));
        assert_eq!(ask("affinity 104 0,4-7"), ok("--affinity 0,4-7"));
        assert_eq!(ask("affinity 104 all"), ok("--delete affinity"));
        assert_eq!(ask("affinity 999 1"), (3, String::new()));
        assert_eq!(ask("backup 104 off").1, "pvesh delete /cluster/backup/crawlspace-104\n");
        let on = ask("backup 104 on backup-server");
        assert!(on.0 == 0 && on.1.ends_with("pvesh create /cluster/backup --id crawlspace-104 --vmid 104 --storage backup-server --schedule 03:00 --mode snapshot --compress zstd --prune-backups keep-daily=30 --enabled 1 --comment Made by Crawlspace\n"), "{on:?}");
        let on = ask("backup 104 on backup-server 02:30 14");
        assert!(on.0 == 0 && on.1.contains("--schedule 02:30 ") && on.1.contains("keep-daily=14 "), "{on:?}");
        assert_eq!(ask("backup 999 on x"), (3, String::new()));
        let task = "UPID:pve2:0012AB34:0A1B2C3D:6776F0A0:vzdump:104:root@pam:";
        assert_eq!(ask(&format!("stop {task}")), (0, format!("pvesh delete /nodes/pve2/tasks/{task}\n")));
        assert_eq!(ask(&format!("stop {}", task.replace(":104:root@pam:", "::crawlspace@pve!app-1a2b:"))).0, 0);
        // a lock that is not there, one that is not of a backup, one while a backup runs, and one that is left
        let conf = dir.join("etc/pve/nodes/pve2/qemu-server/104.conf");
        for (name, text) in [("hostname", "#!/bin/bash\necho pve2\n".to_string()), ("pgrep", format!("#!/bin/bash\n[ -f {d}/runs ]\n"))] {
            let f = dir.join("bin").join(name);
            std::fs::write(&f, text).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(ask("unlock 104"), (0, String::new()));
        std::fs::write(&conf, "lock: migrate\n[old]\nlock: backup\n").unwrap();
        assert_eq!(ask("unlock 104"), (0, String::new()));
        std::fs::write(&conf, "cores: 2\nlock: backup\n").unwrap();
        std::fs::write(dir.join("runs"), "").unwrap();
        assert_eq!(ask("unlock 104"), (3, String::new()));
        std::fs::remove_file(dir.join("runs")).unwrap();
        assert_eq!(ask("unlock 104"), (0, "qm unlock 104\n".into()));
        assert_eq!(ask("version"), (0, String::new()));
        assert_eq!(ask("updates").1, "apt-get update -q\napt-get -s dist-upgrade\n");
        assert!(ask("upgrade").1.ends_with("DPkg::Lock::Timeout=300 dist-upgrade\n"));
        for bad in ["stop UPID:pve2:0012AB34:0A1B2C3D:6776F0A0:qmigrate:104:root@pam:", "stop UPID:../x:0012AB34:0A1B2C3D:6776F0A0:vzdump:104:root@pam:", "stop 104", "unlock x", "unlock 104;reboot", "backup 104 on x --all 1", "backup 104 on -x", "backup 104 on x 24:00 30", "backup 104 on x 02:30", "backup 104 on x 02:30 0", "backup 104", "upgrade now", "updates;reboot", "version\nreboot", "", "reboot", "affinity 104 1; reboot", "affinity 104 $(reboot)", "affinity 104 1\nreboot", "affinity ../1 1", " affinity 104 1"] {
            assert_eq!(ask(bad), (2, String::new()), "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_round_trip_and_damage() {
        let dir = std::env::temp_dir().join(format!("crawlspace-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut s = Settings { ssh_user: "alex".into(), ..Default::default() };
        s.connections.push(Connection { id: s.free_id(), name: "Attic".into(), ..Default::default() });
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        assert_eq!(s.free_id(), "proxmox-2");
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(dir.join("settings.bad.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_nas_can_have_the_name_of_an_old_one() {
        let t = |a: &str| Truenas { address: a.into(), key_enc: "x".into(), fingerprint: "ab".into(), ..Default::default() };
        let n = |s: &str| NasShare { server: s.into(), path: "/mnt/a".into(), name: "a".into() };
        let mut s = Settings { truenas: vec![t("nas-1.lan"), t("nas-2.lan")], shares: vec![n("NAS-1.lan"), n("nas-2.lan")], open_change: Some(OpenChange { nas: "nas-1.lan".into(), ..Default::default() }), warned: vec!["space nas-1 tank".into(), "space nas-2 tank".into()], ..Default::default() };
        s.forget_nas("nas-1.lan");
        assert_eq!((s.truenas.len(), s.shares.len(), s.open_change.is_none(), &s.warned[..]), (1, 1, true, &["space nas-2 tank".to_string()][..]));
    }
}
