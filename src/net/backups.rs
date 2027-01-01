//! Asks Proxmox for the backups of machines: what there is, what runs and how far it is, and stops
//! one (core/backups.rs).

use crate::core::backups::{ended, newest, Board, Ended, Plan, Run};
use crate::net::hardware::told;
use crate::net::proxmox::{Client, Error};
use reqwest::Method;
use serde_json::Value;
use std::time::Duration;

/// How many lines of a log are read at once.
const LINES: u64 = 500;

/// How a stop ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Done,
    /// It was through before that.
    Through,
    /// Only root may stop this one, as Proxmox started it by itself.
    Root,
}

impl Client {
    /// What runs on these hosts. `was`: what was known before, so that only the new lines of a log
    /// are read.
    pub async fn backup_runs(&self, nodes: &[String], was: &[Run]) -> Result<Vec<Run>, Error> {
        let (mut out, mut problem, mut heard) = (vec![], None, false);
        for n in nodes {
            let all: Vec<Value> = match self.ask_now(n, "tasks?source=active&typefilter=vzdump").await {
                Ok(a) => a,
                Err(e) => {
                    // (a host that is off says nothing about what runs on it)
                    problem = Some(e);
                    continue;
                }
            };
            heard = true;
            for mut r in all.iter().filter_map(Run::read) {
                r.now = was.iter().find(|w| w.id == r.id).map(|w| w.now.clone()).unwrap_or_default();
                // (without its log it is still there, only without a bar)
                if let Err(e) = self.read_log(&mut r).await {
                    log::info!("log of a backup: {e}");
                }
                out.push(r);
            }
        }
        match problem {
            Some(e) if !heard => Err(e),
            _ => Ok(out),
        }
    }

    async fn read_log(&self, r: &mut Run) -> Result<(), Error> {
        // (a job for many machines writes a lot, but never more than this at once)
        for _ in 0..40 {
            let all: Vec<Value> = self.ask_now(&r.node, &format!("tasks/{}/log?start={}&limit={LINES}", r.id, r.now.lines)).await?;
            let mut new = 0;
            for l in &all {
                // (what Proxmox says when there is nothing)
                let (Some(n), Some(t)) = (l["n"].as_u64(), l["t"].as_str()) else { continue };
                if n <= r.now.lines || t == "no content" {
                    continue;
                }
                r.now.read(t);
                r.now.lines = n;
                new += 1;
            }
            if new < LINES {
                break;
            }
        }
        Ok(())
    }

    /// All about the backups of these hosts.
    pub async fn backup_board(&self, nodes: &[String], was: &[Run]) -> Result<Board, Error> {
        let mut b = Board { runs: self.backup_runs(nodes, was).await?, ..Default::default() };
        let (mut seen, mut tasks, mut asked) = (vec![], vec![], vec![]);
        for n in nodes {
            let stores: Vec<Value> = self.ask_now(n, "storage?enabled=1").await.unwrap_or_default();
            let yes = |v: &Value| v.as_u64() == Some(1) || v == true;
            for s in stores.iter().filter(|s| s["content"].as_str().is_some_and(|c| c.split(',').any(|c| c.trim() == "backup"))) {
                let Some(name) = s["storage"].as_str() else { continue };
                // (all hosts see the same in one that they share)
                let key = if yes(&s["shared"]) { name.to_string() } else { format!("{n}/{name}") };
                if asked.contains(&key) {
                    continue;
                }
                let all = if yes(&s["active"]) { self.ask_now::<Vec<Value>>(n, &format!("storage/{name}/content?content=backup")).await.ok() } else { None };
                let list = match all {
                    Some(all) => {
                        asked.push(key);
                        seen.extend(all);
                        &mut b.stores
                    }
                    None => &mut b.away,
                };
                if !list.iter().any(|o| o == name) {
                    list.push(name.into());
                }
            }
            tasks.extend(self.ask_now::<Vec<Value>>(n, "tasks?source=all&typefilter=vzdump&limit=200").await.unwrap_or_default());
        }
        // (one host may reach a storage that another does not)
        b.away.retain(|a| !b.stores.contains(a));
        b.last = newest(&seen);
        b.ended = ended(&tasks);
        b.plans = self.get::<Vec<Value>>("/cluster/backup").await?.iter().filter_map(Plan::read).collect();
        Ok(b)
    }

    /// Stops one that this token started. Another one is for root.
    pub async fn stop_backup(&self, r: &Run) -> Result<Stop, String> {
        if self.ended(r).await?.is_some() {
            return Ok(Stop::Through);
        }
        match self.ask(Method::DELETE, &r.node, &format!("tasks/{}", r.id), &[], 60).await {
            Ok(()) => Ok(Stop::Done),
            Err(Error::NotAllowed) => Ok(Stop::Root),
            Err(e) => Err(told(e)),
        }
    }

    async fn ended(&self, r: &Run) -> Result<Option<Ended>, String> {
        let s: Value = self.ask_now(&r.node, &format!("tasks/{}/status", r.id)).await.map_err(told)?;
        if s["status"] != "stopped" {
            return Ok(None);
        }
        let why = s["exitstatus"].as_str().unwrap_or_default();
        Ok(Some(Ended { id: r.id.clone(), at: 0, why: (why != "OK" && !why.starts_with("WARNINGS")).then(|| why.into()) }))
    }

    /// Waits until a backup that was told to stop has ended.
    pub async fn backup_stopped(&self, r: &Run, limit: Duration) -> Result<Stop, String> {
        let start = tokio::time::Instant::now();
        while start.elapsed() < limit {
            match self.ended(r).await {
                Ok(Some(e)) => return Ok(if e.why.is_some() { Stop::Done } else { Stop::Through }),
                Ok(None) => {}
                Err(why) => log::info!("a backup that is stopped: {why}"),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Err("Proxmox was told to stop it, but it still runs. It may wait for its storage. The Proxmox web page shows its log.".into())
    }

    /// Proxmox locks a machine for a backup, and changes nothing on it until that is gone.
    pub async fn is_locked_for_backup(&self, node: &str, vmid: u32) -> bool {
        self.ask_now::<Value>(node, &format!("qemu/{vmid}/config")).await.is_ok_and(|c| c["lock"] == "backup")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::backups::demo_id;
    use crate::net::proxmox::tests::server;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn reads_only_what_is_new_in_a_log() {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = asked.clone();
        let id = demo_id("a", 101);
        let task = id.clone();
        let c = server(move |line, _| {
            let ok = |v: Value| (200, json!({ "data": v }).to_string());
            let line = line.strip_prefix("GET ").unwrap();
            if line.contains("/log?") {
                let mut s = seen.lock().unwrap();
                s.push(line.split("start=").nth(1).unwrap().to_string());
                return ok(if s.len() == 1 { json!([{ "n": 1, "t": "INFO: Starting Backup of VM 101 (qemu)" }, { "n": 2, "t": "INFO:  10% (1.0 GiB of 10.0 GiB) in 10s, read: 1 MiB/s" }]) } else { json!([{ "n": 2, "t": "INFO:  10% (1.0 GiB of 10.0 GiB) in 10s, read: 1 MiB/s" }, { "n": 3, "t": "INFO:  20% (2.0 GiB of 10.0 GiB) in 20s, read: 1 MiB/s" }]) });
            }
            match line {
                "/nodes/b/tasks?source=active&typefilter=vzdump" => (595, String::new()),
                _ => ok(json!([{ "type": "vzdump", "upid": task, "node": "a", "id": "101", "starttime": 5 }, { "type": "vzdump", "upid": "old", "node": "a", "id": "101", "starttime": 1, "endtime": 2, "status": "OK" }])),
            }
        })
        .await;
        let nodes = ["a".to_string(), "b".into()];
        let one = c.backup_runs(&nodes, &[]).await.unwrap();
        assert_eq!((one.len(), one[0].id.as_str(), one[0].now.percent), (1, id.as_str(), Some(10)));
        let two = c.backup_runs(&nodes, &one).await.unwrap();
        assert_eq!((two[0].now.percent, two[0].now.left), (Some(20), Some(80)));
        assert_eq!(*asked.lock().unwrap(), ["0&limit=500", "2&limit=500"]);
        assert_eq!(c.backup_runs(&nodes[1..], &[]).await, Err(Error::NoAnswer));
    }

    #[tokio::test]
    async fn reads_what_there_is() {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = asked.clone();
        let c = server(move |line, _| {
            let ok = |v: Value| (200, json!({ "data": v }).to_string());
            let line = line.strip_prefix("GET ").unwrap();
            if line.contains("/content?") {
                seen.lock().unwrap().push(line.to_string());
            }
            match line {
                "/nodes/a/storage?enabled=1" | "/nodes/b/storage?enabled=1" => ok(json!([{ "storage": "pbs", "content": "backup", "active": 1, "shared": 1 }, { "storage": "local", "content": "iso", "active": 1 }, { "storage": "old", "content": "iso,backup", "active": 0 }])),
                "/nodes/a/storage/pbs/content?content=backup" => ok(json!([{ "volid": "pbs:1", "vmid": 101, "ctime": 5, "size": 7 }, { "volid": "pbs:2", "vmid": "101", "ctime": 9, "size": 8 }])),
                "/nodes/a/tasks?source=all&typefilter=vzdump&limit=200" => ok(json!([{ "type": "vzdump", "upid": "x", "node": "a", "id": "101", "starttime": 1, "endtime": 12, "status": "no space" }])),
                "/cluster/backup" => ok(json!([{ "id": "crawlspace-101", "vmid": "101", "storage": "pbs", "schedule": "03:00", "enabled": 1 }])),
                _ => ok(json!([])),
            }
        })
        .await;
        let b = c.backup_board(&["a".into(), "b".into()], &[]).await.unwrap();
        assert_eq!((&b.stores[..], &b.away[..]), (&["pbs".to_string()][..], &["old".to_string()][..]));
        assert_eq!((b.last[&101].id.as_str(), b.ended[&101].why.as_deref(), b.plans.len()), ("pbs:2", Some("no space"), 1));
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stops_its_own_and_leaves_others_to_root() {
        let r = |id: &str| Run { node: "a".into(), id: id.into(), ..Default::default() };
        let ends = Arc::new(Mutex::new(vec![]));
        let e = ends.clone();
        let c = server(move |line, _| {
            let mut ends = e.lock().unwrap();
            match line.split_once(' ').unwrap() {
                ("DELETE", "/nodes/a/tasks/mine") => {
                    ends.push("mine");
                    (200, r#"{"data":null}"#.into())
                }
                ("DELETE", _) => (403, String::new()),
                (_, p) if p.contains("/through/") => (200, r#"{"data":{"status":"stopped","exitstatus":"OK"}}"#.into()),
                (_, p) if p.contains("/mine/") && !ends.is_empty() => (200, r#"{"data":{"status":"stopped","exitstatus":"interrupted by signal"}}"#.into()),
                (_, "/nodes/a/qemu/101/config") => (200, r#"{"data":{"lock":"backup"}}"#.into()),
                (_, p) if p.ends_with("/config") => (200, r#"{"data":{"cores":2}}"#.into()),
                _ => (200, r#"{"data":{"status":"running"}}"#.into()),
            }
        })
        .await;
        assert_eq!(c.stop_backup(&r("through")).await, Ok(Stop::Through));
        assert_eq!(c.stop_backup(&r("night")).await, Ok(Stop::Root));
        assert_eq!(c.stop_backup(&r("mine")).await, Ok(Stop::Done));
        assert_eq!(c.backup_stopped(&r("mine"), Duration::from_secs(5)).await, Ok(Stop::Done));
        assert!(c.backup_stopped(&r("night"), Duration::from_millis(5)).await.unwrap_err().contains("still runs"));
        assert!(c.is_locked_for_backup("a", 101).await && !c.is_locked_for_backup("a", 102).await);
    }
}
