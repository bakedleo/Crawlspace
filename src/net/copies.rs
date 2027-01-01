//! Sets up, changes and ends the copies of datasets on another TrueNAS (core/copies.rs). It uses
//! TrueNAS's own snapshot and replication tasks, so they go on without this PC.

use crate::core::copies::{is_free, no_room, target, task, task_name, Copy, FOLDER, SCHEMA};
use crate::net::nas::{number, Lent, Nas, Said, Session};
use base64::Engine;
use serde_json::{json, Value};

/// The key of a TrueNAS for fetching copies. It is made there and stays there.
const KEY: &str = "Crawlspace backups";
/// All that the key's user may do with sudo and no password. TrueNAS sets up the same by itself.
const ZFS: &str = "/usr/sbin/zfs";

/// What to copy, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    pub source: String,
    pub pool: String,
    pub days: u32,
    pub hour: u32,
}

/// What takes a step back when a later one fails.
enum Undo {
    /// The call, and its input.
    From(&'static str, Value),
    To(&'static str, Value),
    /// SSH was off before.
    Ssh,
}

fn snapshots(o: &Order) -> Value {
    json!({ "dataset": o.source, "recursive": false, "lifetime_value": o.days, "lifetime_unit": "DAY", "naming_schema": SCHEMA, "schedule": schedule("0", o.hour), "enabled": true })
}

fn schedule(minute: &str, hour: u32) -> Value {
    json!({ "minute": minute, "hour": hour.to_string(), "dom": "*", "month": "*", "dow": "*" })
}

/// Lets `to` copy a dataset of `from` each night, and starts with it now.
pub async fn start(from: &Nas, to: &Nas, o: &Order) -> Said<()> {
    let mut a = open(from).await?;
    let mut b = open(to).await?;
    let mut undo = vec![];
    let Err(why) = set_up(from, &mut a, &mut b, o, &mut undo).await else { return Ok(()) };
    log::warn!("copy: {why}");
    // (a connection may be what failed)
    let (mut a, mut b) = (open(from).await, open(to).await);
    let mut left = false;
    for u in undo.into_iter().rev() {
        let done = match (u, &mut a, &mut b) {
            (Undo::From(call, input), Ok(a), _) => a.call(call, input).await.map(|_| ()),
            (Undo::To(call, input), _, Ok(b)) => b.call(call, input).await.map(|_| ()),
            (Undo::Ssh, Ok(a), _) => stop_ssh(a).await,
            _ => Err("no connection".into()),
        };
        if let Err(e) = done {
            log::warn!("copy: not taken back: {e}");
            left = true;
        }
    }
    Err(if left { format!("{why} Some of what was set up for it could not be taken back. Look at Data Protection on the web pages of both TrueNAS servers.") } else { format!("{why} Everything is as it was before.") })
}

async fn open(nas: &Nas) -> Said<Lent> {
    nas.open().await.map_err(|e| if e.contains(nas.host()) { e } else { format!("{}: {e}", nas.host()) })
}

async fn stop_ssh(a: &mut Session) -> Said<()> {
    a.call("service.update", json!(["ssh", { "enable": false }])).await?;
    a.call("service.control", json!(["STOP", "ssh", { "silent": false }])).await.map(|_| ())
}

async fn set_up(from: &Nas, a: &mut Session, b: &mut Session, o: &Order, undo: &mut Vec<Undo>) -> Said<()> {
    let host = from.host().to_lowercase();
    // what there is
    let all = a.rows::<Value>("pool.dataset.query", json!([[["id", "=", o.source]], { "extra": { "flat": true, "retrieve_children": false } }])).await?;
    let source = all.iter().find(|d| d["id"] == o.source.as_str()).ok_or_else(|| format!("{host} has no dataset {} any more.", o.source))?;
    if source["encrypted"] == true {
        return Err(format!("{} is encrypted. A copy of it could not be opened without its key on the other TrueNAS, so make that one on the web page of the TrueNAS.", o.source));
    }
    let there = b.rows::<Value>("pool.dataset.query", json!([[["type", "=", "FILESYSTEM"]], { "extra": { "flat": true, "retrieve_user_props": false } }])).await?;
    let pool = there.iter().find(|d| d["id"] == o.pool.as_str()).ok_or_else(|| format!("There is no pool {} any more.", o.pool))?;
    if pool["locked"] == true {
        return Err(format!("The pool {} is locked. Unlock it on the web page of the TrueNAS first.", o.pool));
    }
    if let Some(why) = no_room(number(&source["used"]), number(&pool["available"])) {
        return Err(why);
    }
    let tasks = b.rows::<Value>("replication.query", json!([])).await?;
    if tasks.iter().filter_map(task).any(|(_, t)| t.source == o.source && t.host == host) {
        return Err(format!("There is a copy of {} already.", o.source));
    }
    let names: Vec<String> = there.iter().chain(&tasks).filter_map(|d| d["target_dataset"].as_str().or(d["id"].as_str())).map(String::from).collect();
    let goal = target(&names, &o.pool, &host, &o.source);

    // the way from one to the other: SSH with a key that only the second one has
    let user = a.rows::<Value>("user.query", json!([[["username", "=", from.user()]]])).await?.into_iter().find(|u| u["username"] == from.user()).ok_or_else(|| format!("{host} does not know the user {}.", from.user()))?;
    if user["shell"].as_str().is_some_and(|s| s.ends_with("nologin") || s.ends_with("false")) {
        return Err(format!("The user {} of {host} may not use a shell, which copying needs. Change that on the web page of the TrueNAS, or connect it with truenas_admin.", from.user()));
    }
    let config = a.call("ssh.config", json!([])).await?;
    let known = ["host_ed25519_key_pub", "host_ecdsa_key_pub", "host_rsa_key_pub"].iter().find_map(|k| host_key(config[*k].as_str()?)).ok_or_else(|| format!("{host} has no SSH host key yet. Turn on its SSH service once, then try again."))?;
    let port = config["tcpport"].as_u64().unwrap_or(22);
    if !a.rows::<Value>("service.query", json!([])).await?.iter().any(|s| s["service"] == "ssh" && s["state"] == "RUNNING") {
        undo.push(Undo::Ssh);
        a.run("ssh").await?;
    }
    let (connection, public) = connect(b, &host, port, from.user(), &known, undo).await?;
    let root = from.user() == "root";
    let mut form = json!({});
    let keys = user["sshpubkey"].as_str().unwrap_or_default();
    if !crate::core::nas::has_key(keys, &public) {
        form["sshpubkey"] = json!(format!("{}\n{}", keys.trim_end(), public.trim()).trim());
    }
    let mut sudo: Vec<Value> = user["sudo_commands_nopasswd"].as_array().cloned().unwrap_or_default();
    if !root && !sudo.iter().any(|c| c == "ALL" || c == ZFS) {
        sudo.push(json!(ZFS));
        form["sudo_commands_nopasswd"] = json!(sudo);
    }
    if form != json!({}) {
        let mut before = json!({});
        for k in form.as_object().into_iter().flat_map(|f| f.keys()) {
            before[k] = user[k].clone();
        }
        undo.push(Undo::From("user.update", json!([user["id"], before])));
        a.call("user.update", json!([user["id"], form])).await?;
    }
    // (says now, and not at night, when the way does not work)
    let seen = b.rows::<String>("replication.list_datasets", json!(["SSH", connection])).await.map_err(|e| format!("It can't sign in to {host} by SSH. {e}"))?;
    if !seen.contains(&o.source) {
        return Err(format!("It signs in to {host} by SSH, but does not see {} there.", o.source));
    }

    // the snapshots, and who fetches them
    let made = a.call("pool.snapshottask.create", json!([snapshots(o)])).await?;
    undo.push(Undo::From("pool.snapshottask.delete", json!([made["id"]])));
    if let Some(id) = snapshot(a, &o.source).await? {
        undo.push(Undo::From("pool.snapshot.delete", json!([id])));
    }
    let folder = format!("{}/{FOLDER}", o.pool);
    if !names.contains(&folder) {
        b.call("pool.dataset.create", json!([{ "name": folder, "type": "FILESYSTEM" }])).await?;
        undo.push(Undo::To("pool.dataset.delete", json!([folder])));
    }
    let mut form = json!({
        "name": task_name(&o.source, &host), "direction": "PULL", "transport": "SSH", "ssh_credentials": connection, "sudo": !root,
        "source_datasets": [o.source], "target_dataset": goal, "recursive": false, "properties": true,
        "naming_schema": [SCHEMA], "auto": true, "schedule": schedule("15", o.hour),
        "readonly": "SET", "allow_from_scratch": false, "retention_policy": "CUSTOM", "lifetime_value": o.days, "lifetime_unit": "DAY",
    });
    if pool["encrypted"] == true {
        form["encryption"] = json!(true);
        form["encryption_inherit"] = json!(true);
    }
    let made = b.call("replication.create", json!([form])).await?;
    undo.push(Undo::To("replication.delete", json!([made["id"]])));
    // (it goes on by itself)
    b.call("replication.run", json!([made["id"]])).await.map(|_| ())
}

/// The SSH connection of `b` to a host, with what is known of that host now, and the public key.
async fn connect(b: &mut Session, host: &str, port: u64, user: &str, known: &str, undo: &mut Vec<Undo>) -> Said<(i64, String)> {
    let all = b.rows::<Value>("keychaincredential.query", json!([])).await?;
    let one = |name: &str, kind: &str| all.iter().find(|c| c["name"] == name && c["type"] == kind);
    let name = format!("Crawlspace: {host}");
    let key = one(KEY, "SSH_KEY_PAIR");
    let lost = || "The TrueNAS sent an SSH connection that Crawlspace does not understand.".to_string();
    let id = match (one(&name, "SSH_CREDENTIALS"), key) {
        (Some(c), Some(key)) => {
            let new = json!({ "host": host, "port": port, "username": user, "private_key": key["id"], "remote_host_key": known, "connect_timeout": 10 });
            let old = &c["attributes"];
            if new.as_object().into_iter().flatten().any(|(k, v)| old[k] != *v) {
                undo.push(Undo::To("keychaincredential.update", json!([c["id"], { "attributes": old }])));
                b.call("keychaincredential.update", json!([c["id"], { "attributes": new }])).await?;
            }
            c["id"].as_i64()
        }
        (Some(_), None) => return Err(format!("The TrueNAS has an SSH connection called {name}, but not its key. Delete it under Credentials on the web page of the TrueNAS, then try again.")),
        (None, key) => {
            let private = key.map_or(json!({ "generate_key": true, "name": KEY }), |k| json!({ "generate_key": false, "existing_key_id": k["id"] }));
            let form = json!({ "connection_name": name, "setup_type": "MANUAL", "private_key": private, "manual_setup": { "host": host, "port": port, "username": user, "remote_host_key": known, "connect_timeout": 10 } });
            let made = b.call("keychaincredential.setup_ssh_connection", json!([form])).await?;
            undo.push(Undo::To("keychaincredential.delete", json!([made["id"]])));
            made["id"].as_i64()
        }
    };
    // (the key stays when something fails later: it opens nothing by itself)
    let keys = b.rows::<Value>("keychaincredential.query", json!([[["name", "=", KEY]]])).await?;
    let public = keys.iter().find(|k| k["name"] == KEY).and_then(|k| k["attributes"]["public_key"].as_str()).ok_or_else(lost)?;
    Ok((id.ok_or_else(lost)?, public.trim().into()))
}

/// A host key as TrueNAS keeps it, without its comment.
fn host_key(packed: &str) -> Option<String> {
    let text = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(packed.trim()).ok()?).ok()?;
    let mut p = text.split_whitespace();
    Some(format!("{} {}", p.next()?, p.next()?))
}

/// A snapshot for the copy, now. None: there is one from this minute.
async fn snapshot(a: &mut Session, dataset: &str) -> Said<Option<Value>> {
    let form = json!([{ "dataset": dataset, "naming_schema": SCHEMA }]);
    // (25.04 has the older name)
    let made = match a.call("pool.snapshot.create", form.clone()).await {
        Err(why) if !why.contains("exists") => a.call("zfs.snapshot.create", form).await.map_err(|_| why),
        other => other,
    };
    match made {
        Ok(s) => Ok(Some(s["id"].clone())),
        Err(why) if why.contains("exists") => Ok(None),
        Err(why) => Err(why),
    }
}

/// The task as it is now, if the copy is still renewed.
async fn now(b: &mut Session, c: &Copy) -> Said<Option<crate::core::copies::Task>> {
    Ok(b.rows::<Value>("replication.query", json!([])).await?.iter().filter_map(task).find(|(id, _)| *id == c.id).map(|t| t.1))
}

/// Copies what is new since the last time, now.
pub async fn run(from: &Nas, to: &Nas, c: &Copy) -> Said<()> {
    let mut b = open(to).await?;
    let t = now(&mut b, c).await?.ok_or("This copy is not renewed any more.")?;
    if t.went == crate::core::copies::Went::Running {
        return Err("It is being copied already.".into());
    }
    let mut a = open(from).await?;
    snapshot(&mut a, &t.source).await?;
    b.call("replication.run", json!([t.id])).await.map(|_| ())
}

/// Our copies as they are now, and nothing else: for following one that runs.
pub async fn look(to: &Nas) -> Said<Vec<(String, crate::core::copies::Task)>> {
    Ok(open(to).await?.rows::<Value>("replication.query", json!([])).await?.iter().filter_map(task).collect())
}

/// What the task that stops a copy is called on the TrueNAS, for the moment that it is there.
const STOPPER: &str = "Crawlspace: stop a backup";

/// Ends the program that writes the copy. TrueNAS has no button and no call for that, and it starts
/// the program up to five times again, with longer and longer waits. None: a name that does not
/// belong into a command.
fn ends(copy: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/-_.: ".contains(c);
    let first = copy.chars().next().filter(|c| c.is_ascii_alphanumeric())?;
    if !copy.chars().all(plain) || !copy.contains('/') {
        return None;
    }
    // (in brackets, so that the command does not find itself)
    let rest = copy[1..].replace('.', "[.]");
    Some(format!("for i in 1 2 3 4 5 6; do pkill -TERM -f '^([^ ]*sudo )?([^ ]*/)?zfs (recv|receive) .* [{first}]{rest}$'; sleep 0.5; done; true"))
}

/// Stops a copy that runs now. What is there already stays, and the next time goes on with the
/// rest. Gives back when it ended, as the TrueNAS says it, or None when it was through before.
pub async fn halt(to: &Nas, c: &Copy, limit: std::time::Duration) -> Said<Option<i64>> {
    use crate::core::copies::Went;
    let mut b = open(to).await?;
    let t = now(&mut b, c).await?.ok_or("This copy is not renewed any more.")?;
    if t.went != Went::Running {
        return Ok(None);
    }
    let command = ends(&c.id).ok_or_else(|| format!("The name {} has signs in it that Crawlspace does not put into a command, so it can't stop this copy.", c.id))?;
    // (one that is left from a PC that went off)
    for old in b.rows::<Value>("cronjob.query", json!([[["description", "=", STOPPER]]])).await? {
        b.call("cronjob.delete", json!([old["id"]])).await?;
    }
    // (off, so it never runs by itself)
    let form = json!([{ "user": "root", "command": command, "description": STOPPER, "enabled": false, "stdout": true, "stderr": true, "schedule": schedule("0", 0) }]);
    let made = b.call("cronjob.create", form).await?;
    let id = made["id"].clone();
    let r = until_it_ends(&mut b, c, &id, limit).await;
    // (the connection may be what failed)
    if b.call("cronjob.delete", json!([id])).await.is_err() {
        if let Err(why) = async { open(to).await?.call("cronjob.delete", json!([id])).await }.await {
            log::warn!("copy: the task that stops one is still there, turned off: {why}");
        }
    }
    r
}

async fn until_it_ends(b: &mut Session, c: &Copy, job: &Value, limit: std::time::Duration) -> Said<Option<i64>> {
    use crate::core::copies::Went;
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        let run = b.call("cronjob.run", json!([job, false])).await?;
        b.wait(run, std::time::Duration::from_secs(60)).await?;
        match now(b, c).await? {
            Some(t) if t.went == Went::Running => {}
            Some(t) if t.went == Went::Bad => return Ok(Some(t.at.unwrap_or_default())),
            _ => return Ok(None),
        }
    }
    Err("The TrueNAS still copies. Try again, or look at Jobs on its web page.".into())
}

/// Another hour, or older versions for longer or shorter.
pub async fn change(from: &Nas, to: &Nas, c: &Copy, days: u32, hour: u32) -> Said<()> {
    let (mut a, mut b) = (open(from).await?, open(to).await?);
    let t = now(&mut b, c).await?.ok_or("This copy is not renewed any more.")?;
    let o = Order { source: t.source, pool: String::new(), days, hour };
    match tasks_of(&mut a, &o.source).await?.first() {
        Some(id) => a.call("pool.snapshottask.update", json!([id, snapshots(&o)])).await?,
        // (somebody deleted it, so nothing new would be copied)
        None => a.call("pool.snapshottask.create", json!([snapshots(&o)])).await?,
    };
    b.call("replication.update", json!([t.id, { "schedule": schedule("15", hour), "lifetime_value": days, "lifetime_unit": "DAY" }])).await.map(|_| ())
}

async fn tasks_of(a: &mut Session, source: &str) -> Said<Vec<i64>> {
    Ok(a.rows::<Value>("pool.snapshottask.query", json!([])).await?.iter().filter(|t| t["dataset"] == source && t["naming_schema"] == SCHEMA).filter_map(|t| t["id"].as_i64()).collect())
}

/// No more snapshots for copies of a dataset. Those that are there still go when they are old.
async fn no_more(from: Option<&Nas>, source: &str) -> Said<()> {
    let Some(from) = from else { return Err("It is not connected.".into()) };
    let mut a = open(from).await?;
    for id in tasks_of(&mut a, source).await? {
        if a.call("pool.snapshottask.delete", json!([id, { "fixate_removal_date": true }])).await.is_err() {
            a.call("pool.snapshottask.delete", json!([id])).await?;
        }
    }
    Ok(())
}

/// Ends it, and leaves the copy as it is. `shared`: another TrueNAS copies the same dataset, so its
/// snapshots go on. Gives back what is good to know.
pub async fn stop(from: Option<&Nas>, to: &Nas, c: &Copy, shared: bool) -> Said<String> {
    let mut b = open(to).await?;
    let Some(t) = now(&mut b, c).await? else { return Ok(String::new()) };
    if t.went == crate::core::copies::Went::Running {
        return Err("It is being copied now. Wait until that is done.".into());
    }
    b.call("replication.delete", json!([t.id])).await?;
    if shared {
        return Ok(String::new());
    }
    Ok(match no_more(from, &t.source).await {
        Ok(()) => String::new(),
        Err(_) => format!(" {} could not be reached and still takes a snapshot of {} each night. Delete that under Data Protection on its web page.", t.host, t.source),
    })
}

/// Makes the copy a dataset like any other, for when the first one is gone. `id`: what it is called
/// then.
pub async fn take(from: Option<&Nas>, to: &Nas, c: &Copy, shared: bool, id: &str) -> Said<String> {
    let mut b = open(to).await?;
    let ask = json!([[["dataset", "=", c.id]], { "limit": 1 }]);
    let there = match b.rows::<Value>("pool.snapshot.query", ask.clone()).await {
        // (25.04 has the older name)
        Err(_) => b.rows::<Value>("zfs.snapshot.query", ask).await?,
        Ok(all) => all,
    };
    if there.is_empty() {
        return Err("There is no whole copy yet.".into());
    }
    // (never into something that is there)
    let taken = b.rows::<Value>("pool.dataset.query", json!([[], { "extra": { "flat": true, "properties": [] } }])).await?;
    let taken: Vec<String> = taken.iter().filter_map(|d| d["id"].as_str()).filter(|d| *d != c.id).map(String::from).collect();
    if !is_free(id, &taken) {
        return Err(format!("There is a dataset called {id} already. Pick another name."));
    }
    // (first of all, so that the next night does not take back what is changed from now on)
    let note = stop(from, to, c, shared).await?;
    b.call("pool.dataset.update", json!([c.id, { "readonly": "OFF" }])).await.map_err(|e| format!("The copy is not renewed any more, but it is still read-only. {e}"))?;
    if id == c.id {
        return Ok(note);
    }
    // (the read-only share of the copy would lead to a folder that is gone)
    let named = match share(to, c, false).await {
        // (TrueNAS wants force for every new name, and nothing uses the copy any more)
        Ok(()) => b.call("pool.dataset.rename", json!([c.id, { "new_name": id, "force": true }])).await.map(|_| ()),
        Err(why) => Err(why),
    };
    Ok(match named {
        Ok(()) => note,
        Err(why) => format!("{note} It is still called {}, because the TrueNAS did not give it the new name. {why}", c.id),
    })
}

/// Lets people look into the copy by SMB, without changing anything.
pub async fn share(to: &Nas, c: &Copy, on: bool) -> Said<()> {
    let mut b = open(to).await?;
    let all = b.rows::<Value>("sharing.smb.query", json!([])).await?;
    let ours: Vec<&Value> = all.iter().filter(|s| s["path"].as_str().is_some_and(|p| p.trim_end_matches('/') == c.path)).collect();
    if !on {
        for s in ours {
            b.call("sharing.smb.delete", json!([s["id"]])).await?;
        }
        return Ok(());
    }
    if c.path.is_empty() {
        return Err("There is no whole copy yet.".into());
    }
    match ours.first() {
        Some(s) => b.call("sharing.smb.update", json!([s["id"], { "enabled": true, "readonly": true }])).await?,
        None => b.call("sharing.smb.create", json!([{ "name": c.name(), "path": c.path, "readonly": true, "comment": "A copy, made by Crawlspace", "purpose": "DEFAULT_SHARE", "options": { "purpose": "DEFAULT_SHARE" } }])).await?,
    };
    b.run("cifs").await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::copies::Went;
    use crate::net::nas::tests::server;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<(String, Value)>>>;

    /// The TrueNAS with the files (`first`) or the one for the copy. It writes down what it is told to
    /// change, and refuses `fails`.
    async fn nas(first: bool, fails: &'static str, tasks: Value) -> (Nas, Log) {
        let log: Log = Arc::default();
        let seen = log.clone();
        let s = server(move |method, p| {
            if !(method.ends_with(".query") || ["auth.login_ex", "core.ping", "ssh.config", "replication.list_datasets", "core.get_jobs"].contains(&method)) {
                seen.lock().unwrap().push((method.into(), p.clone()));
            }
            if method == fails {
                return Err(json!({ "code": -32001, "data": { "reason": "[EFAULT] No luck" } }));
            }
            let size = |n: u64| json!({ "parsed": n });
            Ok(match method {
                "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                "pool.dataset.query" if first => json!([{ "id": "tank/photos", "used": size(50), "encrypted": false }]),
                "pool.dataset.query" => json!([{ "id": "pool", "used": size(50), "available": size(100), "encrypted": false }, { "id": "pool/backups/127-photos" }]),
                "replication.query" => tasks.clone(),
                "user.query" => json!([{ "id": 70, "username": "admin", "shell": "/usr/bin/zsh", "sshpubkey": "ssh-ed25519 AAAAold me", "sudo_commands_nopasswd": [] }]),
                "ssh.config" => json!({ "tcpport": 22, "host_ed25519_key_pub": base64::engine::general_purpose::STANDARD.encode("ssh-ed25519 AAAAhost root@nas\n") }),
                "service.query" => json!([{ "id": 1, "service": "ssh", "state": "STOPPED" }]),
                "service.control" => json!(5),
                "core.get_jobs" => json!([{ "id": 5, "state": "SUCCESS" }]),
                "keychaincredential.query" if p[0][0][2] == KEY => json!([{ "id": 8, "name": KEY, "type": "SSH_KEY_PAIR", "attributes": { "public_key": "ssh-rsa AAAAnew root@pool\n" } }]),
                "keychaincredential.query" => json!([]),
                "replication.list_datasets" => json!(["tank", "tank/photos"]),
                "pool.snapshottask.query" => json!([{ "id": 21, "dataset": "tank/photos", "naming_schema": SCHEMA }, { "id": 22, "dataset": "tank/photos", "naming_schema": "auto-%Y" }]),
                "pool.snapshot.query" => json!([{ "id": "x" }]),
                "sharing.smb.query" => json!([]),
                "pool.snapshot.create" => json!({ "id": "tank/photos@crawlspace-1" }),
                _ => json!({ "id": 9 }),
            })
        })
        .await;
        (s, log)
    }

    fn names(l: &Log) -> Vec<String> {
        l.lock().unwrap().iter().map(|c| c.0.clone()).collect()
    }

    fn order() -> Order {
        Order { source: "tank/photos".into(), pool: "pool".into(), days: 30, hour: 2 }
    }

    #[tokio::test]
    async fn starts_a_copy() {
        let ((a, la), (b, lb)) = (nas(true, "", json!([])).await, nas(false, "", json!([])).await);
        start(&a, &b, &order()).await.unwrap();
        assert_eq!(names(&la), ["service.update", "service.control", "user.update", "pool.snapshottask.create", "pool.snapshot.create"]);
        assert_eq!(la.lock().unwrap()[2].1, json!([70, { "sshpubkey": "ssh-ed25519 AAAAold me\nssh-rsa AAAAnew root@pool", "sudo_commands_nopasswd": [ZFS] }]));
        assert_eq!(names(&lb), ["keychaincredential.setup_ssh_connection", "pool.dataset.create", "replication.create", "replication.run"]);
        let l = lb.lock().unwrap();
        assert_eq!(l[0].1[0]["manual_setup"]["remote_host_key"], "ssh-ed25519 AAAAhost");
        // (there is something by the first name)
        assert_eq!((&l[2].1[0]["target_dataset"], &l[2].1[0]["allow_from_scratch"], &l[2].1[0]["readonly"]), (&json!("pool/backups/127-photos-2"), &json!(false), &json!("SET")));
    }

    #[tokio::test]
    async fn takes_everything_back_when_it_fails() {
        let ((a, la), (b, lb)) = (nas(true, "", json!([])).await, nas(false, "replication.run", json!([])).await);
        let why = start(&a, &b, &order()).await.unwrap_err();
        assert_eq!(why, "No luck. Everything is as it was before.");
        assert_eq!(names(&la)[5..], ["pool.snapshot.delete", "pool.snapshottask.delete", "user.update", "service.update", "service.control"]);
        assert_eq!(la.lock().unwrap()[7].1, json!([70, { "sshpubkey": "ssh-ed25519 AAAAold me", "sudo_commands_nopasswd": [] }]));
        assert_eq!(names(&lb)[4..], ["replication.delete", "pool.dataset.delete", "keychaincredential.delete"]);
        // no room: nothing is even begun
        let (small, l) = nas(false, "", json!([])).await;
        let big = server(|m, _| Ok(match m { "auth.login_ex" => json!({ "response_type": "SUCCESS" }), _ => json!([{ "id": "tank/photos", "used": { "parsed": 99 } }]) })).await;
        assert!(start(&big, &small, &order()).await.unwrap_err().contains("only") && names(&l).is_empty());
    }

    fn one(state: &str) -> Value {
        json!([{ "id": 3, "name": task_name("tank/photos", "127.0.0.1"), "direction": "PULL", "enabled": true, "source_datasets": ["tank/photos"], "target_dataset": "pool/backups/nas-photos", "state": { "state": state, "last_snapshot": "x" } }])
    }

    #[tokio::test]
    async fn uses_a_copy_when_the_first_is_gone() {
        let c = Copy { id: "pool/backups/nas-photos".into(), path: "/mnt/pool/backups/nas-photos".into(), task: task(&one("FINISHED")[0]).map(|t| t.1), ..Default::default() };
        let (b, l) = nas(false, "", one("FINISHED")).await;
        let note = take(None, &b, &c, false, "pool/photos").await.unwrap();
        assert!(note.contains("could not be reached"), "{note}");
        assert_eq!(*l.lock().unwrap(), [("replication.delete".to_string(), json!([3])), ("pool.dataset.update".into(), json!([c.id, { "readonly": "OFF" }])), ("pool.dataset.rename".into(), json!([c.id, { "new_name": "pool/photos", "force": true }]))]);
        // the first one answers: its snapshots for this end too, and no others
        let ((a, la), (b, _)) = (nas(true, "", json!([])).await, nas(false, "", one("FINISHED")).await);
        assert_eq!(take(Some(&a), &b, &c, false, &c.id).await.unwrap(), "");
        assert_eq!(*la.lock().unwrap(), [("pool.snapshottask.delete".to_string(), json!([21, { "fixate_removal_date": true }]))]);
        // not while it is written to
        let (b, l) = nas(false, "", one("RUNNING")).await;
        assert!(take(None, &b, &c, false, &c.id).await.unwrap_err().contains("being copied now") && names(&l).is_empty());
        assert_eq!(task(&one("RUNNING")[0]).unwrap().1.went, Went::Running);
    }

    #[test]
    fn only_the_program_of_this_copy_ends() {
        let c = ends("tank/backups/nas-my.photos").unwrap();
        assert!(c.contains(" [t]ank/backups/nas-my[.]photos$'") && c.len() < 1000, "{c}");
        for bad in ["tank/a'b", "tank/$(x)", "tank", "", "-x/y", "tank/a;b", "tank/a\nb"] {
            assert_eq!(ends(bad), None, "{bad}");
        }
        assert!(ends("tank/backups/nas-my photos").is_some());
    }

    /// With the real pkill: two programs that look like the ones of TrueNAS, and only one goes.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_command_finds_it() {
        use std::os::unix::process::CommandExt;
        use std::process::Command;
        let like = |args: &str| Command::new("bash").arg0(format!("zfs recv -s -F -x sharenfs {args}")).args(["-c", "read -t 20 < <(sleep 20)"]).spawn().unwrap();
        // (only the name of the program is made up, so the pattern must not want the end of it)
        let name = format!("pool{}/backups/a", std::process::id());
        let mut all = [like(&name), like(&format!("{name}-2")), like(&format!("other/{name}"))];
        std::thread::sleep(std::time::Duration::from_millis(300));
        let pattern = ends(&name).unwrap().replace("$'", "( -c .*)?$'").replace("1 2 3 4 5 6", "1");
        assert!(Command::new("sh").args(["-c", &pattern]).status().unwrap().success());
        let gone: Vec<bool> = all.iter_mut().map(|c| c.try_wait().unwrap().is_some()).collect();
        for c in &mut all {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert_eq!(gone, [true, false, false]);
    }

    #[tokio::test]
    async fn stops_a_copy_that_starts_again_by_itself() {
        let long = std::time::Duration::from_secs(30);
        let c = Copy { id: "pool/backups/nas-photos".into(), ..Default::default() };
        let serve = |rounds: usize, end: &'static str| async move {
            let l: Log = Arc::default();
            let seen = l.clone();
            let b = server(move |m, p| {
                let runs = seen.lock().unwrap().iter().filter(|c| c.0 == "cronjob.run").count();
                Ok(match m {
                    "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                    "core.ping" => json!("pong"),
                    "cronjob.query" => json!([{ "id": 2 }]),
                    "core.get_jobs" => json!([{ "id": 5, "state": "SUCCESS" }]),
                    "replication.query" => {
                        let mut all = one(if runs < rounds { "RUNNING" } else { end });
                        all[0]["state"]["datetime"] = json!({ "$date": 77 });
                        all
                    }
                    _ => {
                        seen.lock().unwrap().push((m.into(), p.clone()));
                        json!({ "id": 9 })
                    }
                })
            })
            .await;
            (b, l)
        };
        let (b, l) = serve(3, "ERROR").await;
        assert_eq!(halt(&b, &c, long).await, Ok(Some(77)));
        assert_eq!(names(&l), ["cronjob.delete", "cronjob.create", "cronjob.run", "cronjob.run", "cronjob.run", "cronjob.delete"]);
        let all = l.lock().unwrap().clone();
        assert_eq!((&all[1].1[0]["enabled"], &all[5].1), (&json!(false), &json!([9])));
        // it was through meanwhile, or before
        let (b, _) = serve(1, "FINISHED").await;
        assert_eq!(halt(&b, &c, long).await, Ok(None));
        let (b, l) = serve(0, "FINISHED").await;
        assert!(halt(&b, &c, long).await == Ok(None) && names(&l).is_empty());
        // one that does not end: nothing is left behind
        let (b, l) = serve(usize::MAX, "").await;
        assert!(halt(&b, &c, std::time::Duration::from_millis(1)).await.unwrap_err().contains("still copies"));
        assert_eq!(names(&l).last().unwrap(), "cronjob.delete");
    }

    #[tokio::test]
    async fn looks_into_a_copy() {
        let c = Copy { id: "pool/backups/nas-photos".into(), path: "/mnt/pool/backups/nas-photos".into(), ..Default::default() };
        let l: Log = Arc::default();
        let seen = l.clone();
        let b = server(move |m, p| {
            Ok(match m {
                "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                "core.ping" => json!("pong"),
                "sharing.smb.query" => json!([{ "id": 4, "path": "/mnt/pool/other" }]),
                "core.get_jobs" => json!([{ "id": 5, "state": "SUCCESS" }]),
                _ => {
                    seen.lock().unwrap().push((m.into(), p.clone()));
                    json!(5)
                }
            })
        })
        .await;
        share(&b, &c, true).await.unwrap();
        share(&b, &c, false).await.unwrap();
        let l = l.lock().unwrap();
        assert_eq!((l[0].0.as_str(), &l[0].1[0]["name"], &l[0].1[0]["readonly"], l.len()), ("sharing.smb.create", &json!("nas-photos"), &json!(true), 3));
    }
}
