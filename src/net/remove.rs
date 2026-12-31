//! Removes a virtual machine with its disks, and its entry in UniFi. Also what is left of one that
//! was not finished, and entries in UniFi whose machine is gone. The MAC address says what belongs
//! together, never a name alone.

use crate::net::proxmox::{Card, Client, Error};
use crate::net::unifi::{Found, Unifi};
use reqwest::Method;
use std::sync::Arc;

/// How the MAC addresses begin that Proxmox gives to machines.
const PROXMOX: &str = "bc:24:11:";

/// What goes when a machine is removed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Removal {
    pub node: String,
    pub vmid: u32,
    pub name: String,
    pub macs: Vec<String>,
    /// Such as "scsi0 on tank".
    pub disks: Vec<String>,
    pub entries: Vec<Found>,
    /// Those that other machines have too, such as a copy from a backup.
    pub shared: Vec<String>,
    /// Why nobody knows about its entry in UniFi.
    pub unifi: Option<String>,
}

fn told(e: Error) -> String {
    log::warn!("removing a machine: {e}");
    match e {
        Error::NotAllowed => "The token lacks a right. On the Connections page copy the command and run it on this server again.".into(),
        Error::Refused(why) => format!("Proxmox refused: {}", why.trim()),
        _ => e.for_people().into(),
    }
}

impl Removal {
    /// The MAC addresses that no other machine has.
    fn own(&self) -> Vec<String> {
        self.macs.iter().filter(|m| !self.shared.contains(m)).cloned().collect()
    }
}

/// Which of these MAC addresses another machine has as well. An error when a host does not say.
async fn others(client: &Client, node: &str, vmid: u32, macs: &[String]) -> Result<Vec<String>, String> {
    let (all, whole) = client.cards().await.map_err(told)?;
    if !whole {
        return Err("A host is off or does not answer, so nobody knows if another machine has the same MAC address.".into());
    }
    Ok(macs.iter().filter(|m| all.iter().any(|c| (c.vmid != vmid || c.node != node) && c.has(m))).cloned().collect())
}

/// Looks at what would go. Changes nothing.
pub async fn look(client: &Client, unifi: Option<&Unifi>, node: &str, vmid: u32) -> Result<Removal, String> {
    let c = client.config(node, vmid).await.map_err(told)?;
    if c.protected {
        return Err("Proxmox protects this machine against removal. Turn off Protection in its options there first.".into());
    }
    if c.template {
        return Err("This is a template. Remove it in Proxmox.".into());
    }
    let mut r = Removal { node: node.into(), vmid, name: c.name, macs: c.macs, disks: c.disks, ..Default::default() };
    if let Some(u) = unifi {
        let others = others(client, node, vmid, &r.macs).await;
        if let Ok(shared) = &others {
            r.shared = shared.clone();
        }
        if let Err(why) = others {
            r.unifi = Some(why);
            return Ok(r);
        }
        match u.entries(&r.own()).await {
            Ok(e) => r.entries = e,
            Err(e) => r.unifi = Some(e.text().into()),
        }
    }
    Ok(r)
}

/// Deletes the machine that `look` saw, if it is still the same one. Err after that means that
/// only UniFi failed: the first is whether the machine is gone.
pub async fn remove(client: &Client, unifi: Option<&Unifi>, r: &Removal) -> Result<String, (bool, String)> {
    let now = client.config(&r.node, r.vmid).await.map_err(|e| (false, told(e)))?;
    if now.name != r.name || now.macs != r.macs || now.disks != r.disks || now.protected {
        return Err((false, "The machine changed in the meantime, so it stays. Look at it again.".into()));
    }
    let shared = match unifi {
        Some(_) => others(client, &r.node, r.vmid, &r.macs).await.map_err(|e| (false, format!("{e} So nothing was deleted.")))?,
        None => vec![],
    };
    client.delete(&r.node, r.vmid).await.map_err(|e| (false, told(e)))?;
    log::info!("deleted machine {} on {}", r.vmid, r.node);
    let own = Removal { shared, ..r.clone() }.own();
    if own.is_empty() && !r.macs.is_empty() && unifi.is_some() {
        return Ok(format!("{} and its disks are deleted. Its entry in UniFi stays, because another machine has the same MAC address.", r.name));
    }
    after(unifi, &r.name, &own).await.map_err(|e| (true, e))
}

/// The machine is gone. Its entry goes now.
async fn after(unifi: Option<&Unifi>, name: &str, macs: &[String]) -> Result<String, String> {
    let Some(u) = unifi else { return Ok(format!("{name} and its disks are deleted.")) };
    match u.forget(macs).await {
        Ok(0) => Ok(format!("{name} and its disks are deleted. UniFi had no entry for it.")),
        Ok(_) => Ok(format!("{name}, its disks and its entry in UniFi are deleted. Its IP address and DNS name are free again.")),
        Err(e) => Err(format!("{name} and its disks are deleted, but its entry in UniFi is still there. {}", e.text())),
    }
}

/// Removes what is there of a machine that was not finished. Can be done again after an error.
/// `fresh`: it failed just now, so nobody can use it yet, and it may be stopped hard.
pub async fn clean_up(client: &Client, unifi: Option<&Unifi>, name: &str, mac: &str, fresh: bool) -> Result<String, String> {
    let (all, whole) = client.cards().await.map_err(told)?;
    let there: Vec<&Card> = all.iter().filter(|c| c.has(mac)).collect();
    match there[..] {
        [] if !whole => return Err("A host is off or does not answer, so nobody knows if the machine is there. Try again when all hosts are on.".into()),
        [] => {}
        [c] if c.name == name && !c.container => {
            let now = client.config(&c.node, c.vmid).await.map_err(told)?;
            if now.protected || now.template {
                return Err("The machine is protected in Proxmox by now, so it stays.".into());
            }
            if c.running && !fresh {
                return Err(format!("{name} is running, so it may be in use by now, and nothing was deleted. If you don't need it, shut it down first. If you do, press Keep."));
            }
            if c.running {
                client.ask(Method::POST, &c.node, &format!("qemu/{}/status/stop", c.vmid), &[], 120).await.map_err(told)?;
            }
            client.delete(&c.node, c.vmid).await.map_err(told)?;
            log::info!("deleted unfinished machine {} on {}", c.vmid, c.node);
        }
        [c] => return Err(format!("The machine is called {} by now, so it stays. Remove it on the Virtual Machines page.", c.name)),
        _ => return Err("More than one machine has this MAC address, so nothing was deleted.".into()),
    }
    if there.is_empty() {
        let gone = match unifi {
            Some(u) => u.forget(&[mac.to_string()]).await.map_err(|e| format!("Its entry in UniFi is still there. {}", e.text()))?,
            None => 0,
        };
        return Ok(if gone > 0 { format!("The entry of {name} in UniFi is deleted. There was no machine yet.") } else { format!("Nothing is left of {name}.") });
    }
    after(unifi, name, &[mac.to_string()]).await
}

/// The entries in UniFi of machines that are gone: with a MAC address as Proxmox gives them, that
/// no machine or container of these servers has, and not connected now.
pub async fn leftovers(clients: &[Arc<Client>], unifi: &Unifi) -> Result<Vec<Found>, String> {
    let mut known = vec![];
    for c in clients {
        let (cards, whole) = c.cards().await.map_err(told)?;
        if !whole {
            return Err("A host is off or does not answer, so nobody knows which machines it has. Try again when all hosts are on.".into());
        }
        known.extend(cards.into_iter().flat_map(|c| c.macs).map(|m| m.to_lowercase()));
    }
    let all = unifi.idle().await.map_err(|e| e.text().to_string())?;
    Ok(all.into_iter().filter(|e| e.mac.to_lowercase().starts_with(PROXMOX) && !known.contains(&e.mac.to_lowercase())).collect())
}

/// Removes one of them, if it still is one.
pub async fn remove_leftover(clients: &[Arc<Client>], unifi: &Unifi, e: &Found) -> Result<(), String> {
    if !leftovers(clients, unifi).await?.contains(e) {
        return Err("This entry changed in the meantime, so it stays. Look again.".into());
    }
    unifi.forget(&[e.mac.clone()]).await.map(|_| ()).map_err(|e| e.text().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::proxmox::tests::server;
    use crate::net::unifi::tests::gateway;
    use std::sync::Mutex;

    /// Machine 104 with the MAC address of "files" in the gateway, 105 that is protected, and a
    /// container. `other` is the state of the second host.
    async fn proxmox(other: &'static str) -> (Client, Arc<Mutex<Vec<String>>>) {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = asked.clone();
        let c = server(move |line, _| {
            if !line.starts_with("GET") {
                log.lock().unwrap().push(line.to_string());
            }
            let data = match line {
                "GET /cluster/resources" if other == "copy" => r#"[{"type":"node","node":"a","status":"online"},{"type":"qemu","node":"a","vmid":104,"name":"files","status":"stopped"},{"type":"qemu","node":"a","vmid":204,"name":"files","status":"running"}]"#.into(),
                "GET /nodes/a/qemu/204/config" => r#"{"name":"files","net0":"virtio=BC:24:11:00:00:01,bridge=vmbr0"}"#.into(),
                "GET /cluster/resources" => format!(
                    r#"[{{"type":"node","node":"a","status":"online"}},{{"type":"node","node":"b","status":"{other}"}},
                    {{"type":"qemu","node":"a","vmid":104,"name":"files","status":"running"}},
                    {{"type":"qemu","node":"a","vmid":105,"name":"vault","status":"stopped"}},
                    {{"type":"lxc","node":"a","vmid":106,"name":"box","status":"stopped"}}]"#
                ),
                "GET /nodes/a/qemu/104/config" => r#"{"name":"files","net0":"virtio=BC:24:11:00:00:01,bridge=vmbr0","scsi0":"tank:104/vm-104-disk-0.qcow2,size=60G","ide2":"none,media=cdrom","scsihw":"virtio-scsi-single"}"#.into(),
                "GET /nodes/a/qemu/105/config" => r#"{"name":"vault","protection":1}"#.into(),
                "GET /nodes/a/lxc/106/config" => r#"{"hostname":"box","net0":"name=eth0,bridge=vmbr0,hwaddr=BC:24:11:00:00:07"}"#.into(),
                l if l.contains("/tasks/") => r#"{"status":"stopped","exitstatus":"OK"}"#.into(),
                l if l.starts_with("GET") => panic!("{l}"),
                _ => r#""UPID:a:1:2:3:x:104:y:""#.into(),
            };
            (200, format!(r#"{{"data":{data}}}"#))
        })
        .await;
        (c, asked)
    }

    #[tokio::test]
    async fn a_machine_goes_with_its_entry() {
        let (c, asked) = proxmox("online").await;
        let (u, unifi) = gateway(99, true).await;
        let r = look(&c, Some(&u), "a", 104).await.unwrap();
        assert_eq!((r.name.as_str(), &r.disks[..], r.entries.len()), ("files", &["scsi0 on tank".to_string()][..], 1));
        assert_eq!((r.entries[0].ip.as_str(), r.entries[0].dns.as_str()), ("10.0.0.20", "files-1.lan"));
        assert!(asked.lock().unwrap().is_empty());
        let other = Removal { name: "photos".into(), ..r.clone() };
        let disks = Removal { disks: vec![], ..r.clone() };
        for r in [other, disks] {
            assert!(remove(&c, Some(&u), &r).await.is_err() && asked.lock().unwrap().is_empty());
        }
        assert!(remove(&c, Some(&u), &r).await.unwrap().contains("free again"));
        assert_eq!(*asked.lock().unwrap(), ["DELETE /nodes/a/qemu/104?purge=1"]);
        assert_eq!(unifi.lock().unwrap().last().unwrap(), r#"{"cmd":"forget-sta","macs":["bc:24:11:00:00:01"]}"#);
        assert!(look(&c, None, "a", 105).await.unwrap_err().contains("protects"));
    }

    #[tokio::test]
    async fn a_copy_leaves_the_entry_of_the_original() {
        let (c, asked) = proxmox("copy").await;
        let (u, unifi) = gateway(99, true).await;
        let r = look(&c, Some(&u), "a", 104).await.unwrap();
        assert_eq!((r.entries.len(), r.shared.len()), (0, 1));
        assert!(remove(&c, Some(&u), &r).await.unwrap().contains("another machine has the same MAC address"));
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(!unifi.lock().unwrap().iter().any(|l| l.contains("forget-sta")));
        // nobody knows it while a host is off
        let (c, asked) = proxmox("offline").await;
        assert!(look(&c, Some(&u), "a", 104).await.unwrap().unifi.unwrap().contains("host is off"));
        assert!(remove(&c, Some(&u), &r).await.is_err() && asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cleaning_up_goes_by_the_mac_address() {
        let (c, asked) = proxmox("online").await;
        let (u, unifi) = gateway(99, true).await;
        assert!(clean_up(&c, Some(&u), "photos", "BC:24:11:00:00:01", false).await.unwrap_err().contains("called files"));
        assert!(clean_up(&c, Some(&u), "photos", "BC:24:11:00:00:99", false).await.unwrap().contains("Nothing is left"));
        assert!(asked.lock().unwrap().is_empty() && unifi.lock().unwrap().len() == 1);
        assert!(clean_up(&c, Some(&u), "files", "bc:24:11:00:00:01", false).await.unwrap_err().contains("is running"));
        assert!(asked.lock().unwrap().is_empty());
        clean_up(&c, Some(&u), "files", "bc:24:11:00:00:01", true).await.unwrap();
        assert_eq!(*asked.lock().unwrap(), ["POST /nodes/a/qemu/104/status/stop", "DELETE /nodes/a/qemu/104?purge=1"]);
        let (c, _) = proxmox("offline").await;
        assert!(clean_up(&c, Some(&u), "photos", "BC:24:11:00:00:99", false).await.unwrap_err().contains("host is off"));
    }

    #[tokio::test]
    async fn only_entries_without_a_machine_are_left_over() {
        let (c, _) = proxmox("online").await;
        let (u, unifi) = gateway(99, true).await;
        let left = leftovers(&[Arc::new(c)], &u).await.unwrap();
        // (not the one of a machine, and not one that is connected)
        assert_eq!(left.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["gone"]);
        let (c, _) = proxmox("online").await;
        let c = [Arc::new(c)];
        assert!(remove_leftover(&c, &u, &Found { name: "x".into(), ..left[0].clone() }).await.is_err());
        assert_eq!(remove_leftover(&c, &u, &left[0]).await, Ok(()));
        assert!(unifi.lock().unwrap().last().unwrap().contains("bc:24:11:00:00:08"));
        assert!(leftovers(&c, &u).await.unwrap().is_empty());
        let (c, _) = proxmox("offline").await;
        assert!(leftovers(&[Arc::new(c)], &u).await.is_err());
    }
}
