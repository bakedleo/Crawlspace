//! Sets up, changes and ends the copies of datasets on another TrueNAS (core/copies.rs). It uses
//! TrueNAS's own snapshot and replication tasks, so they go on without this PC.

use crate::core::health::Keep;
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
    /// A copy that is there already, to go on with. None: a new one.
    pub into: Option<String>,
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
    let has = match &o.into {
        Some(id) => number(&there.iter().find(|d| d["id"] == id.as_str()).ok_or_else(|| format!("There is no {id} any more."))?["used"]),
        None => 0,
    };
    if let Some(why) = no_room(number(&source["used"]).saturating_sub(has), number(&pool["available"])) {
        return Err(why);
    }
    let tasks = b.rows::<Value>("replication.query", json!([])).await?;
    if tasks.iter().filter_map(task).any(|(_, t)| t.source == o.source && t.host == host) {
        return Err(format!("There is a copy of {} already.", o.source));
    }
    let names: Vec<String> = there.iter().chain(&tasks).filter_map(|d| d["target_dataset"].as_str().or(d["id"].as_str())).map(String::from).collect();
    let goal = match &o.into {
        Some(id) => {
            if tasks.iter().any(|t| t["target_dataset"] == id.as_str()) {
                return Err(format!("Another task copies into {id} already."));
            }
            goes_on(a, b, &o.source, id).await?;
            id.clone()
        }
        None => target(&names, &o.pool, &host, &o.source),
    };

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

/// Whether a copy can go on where it was: both need a snapshot in common. One that was never through
/// has none, and goes on from the one that it began with. Says why not.
async fn goes_on(a: &mut Session, b: &mut Session, source: &str, copy: &str) -> Said<()> {
    let (first, second) = (ours(a, source).await?, ours(b, copy).await?);
    if first.is_empty() || !second.is_empty() && !second.iter().any(|s| first.contains(s)) {
        return Err(format!("{copy} can't go on, because the snapshot that it was made from is not on the first TrueNAS any more. Pick another place, so that it starts from the beginning."));
    }
    Ok(())
}

/// The names of the snapshots for copies.
async fn ours(s: &mut Session, dataset: &str) -> Said<Vec<String>> {
    let all = snapshots_of(s, json!([[["dataset", "=", dataset]]])).await?;
    Ok(all.iter().filter_map(|s| s["id"].as_str()?.rsplit_once('@')).map(|(_, n)| n.to_string()).filter(|n| n.strip_prefix("crawlspace-").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))).collect())
}

/// Nothing was ever through: each whole copy is a snapshot.
pub(super) async fn has_none(s: &mut Session, dataset: &str) -> bool {
    snapshots_of(s, json!([[["dataset", "=", dataset]], { "limit": 1 }])).await.is_ok_and(|all| all.is_empty())
}

/// A copy that was ended during the first time. ZFS does not mount it before it is whole, which
/// tells it from a dataset that somebody made there.
pub(super) async fn is_unfinished(s: &mut Session, dataset: &str, path: &str) -> bool {
    if path.is_empty() || !has_none(s, dataset).await {
        return false;
    }
    match s.call("filesystem.statfs", json!([path])).await {
        // (the folder can be there, and is a part of the dataset around it then)
        Ok(at) => at["source"].as_str().is_some_and(|of| of != dataset),
        Err(why) => why.contains("ENOENT") || why.to_lowercase().contains("not found") || why.contains("No such file"),
    }
}

pub(super) async fn snapshots_of(s: &mut Session, ask: Value) -> Said<Vec<Value>> {
    match s.rows::<Value>("pool.snapshot.query", ask.clone()).await {
        // (25.04 has the older name)
        Err(_) => s.rows::<Value>("zfs.snapshot.query", ask).await,
        Ok(all) => Ok(all),
    }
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

/// Without a new try for so many looks (about 15 seconds), TrueNAS has given up.
const QUIET: u32 = 36;

/// Ends a copy, and again each time that TrueNAS starts it: it has no button and no call to stop,
/// and can go on where it was up to four times, after 1, 2, 4 and 8 seconds. Seen on a real one:
/// `zfs recv` reads on whatever signal it gets, and ends only when its input does. So the ssh that
/// feeds it goes, and TrueNAS then takes the try as failed. Each try is a shell with a session of
/// its own, which tells whose ssh it is. After four seconds all of that session goes by force.
/// Fails when the program is still there. None: a name that does not belong into a command.
fn ends(copy: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/-_.: ".contains(c);
    let first = copy.chars().next().filter(|c| c.is_ascii_alphanumeric())?;
    if !copy.chars().all(plain) || !copy.contains('/') {
        return None;
    }
    // (in brackets, so that the command does not find itself)
    let rest = copy[1..].replace('.', "[.]");
    Some(format!("p='^([^ ]*sudo )?([^ ]*/)?zfs (recv|receive) .* [{first}]{rest}$'; i=0; n=0; c=0; while [ $i -lt 200 ] && [ $n -lt {QUIET} ]; do i=$((i+1)); n=$((n+1)); c=$((c+1)); a=$(pgrep -f \"$p\") || c=0; for x in $a; do n=0; s=$(ps -o sid= -p $x | tr -d ' '); case \"$(ps -o comm= -p ${{s:-0}})\" in sh|dash) pkill -x -s $s ssh; [ $c -gt 10 ] && pkill -KILL -s $s;; *) kill $x;; esac; [ $c -gt 10 ] && kill -KILL $x; done; sleep 0.4; done; [ $n -ge {QUIET} ]"))
}

/// What runs there, for the log, when a copy does not end.
const LIST: &str = "ps -eo pid,ppid,stat,args | grep -E '[z]fs (send|recv|receive)|[z]ettarepl|[z]fs: ' | cut -c1-300 | head -n 20; true";

/// Stops a copy that runs now. What is there already stays, and the next time goes on with the
/// rest. Gives back when it ended, as the TrueNAS says it, or None when it was through before.
pub async fn halt(to: &Nas, c: &Copy, limit: std::time::Duration) -> Said<Option<i64>> {
    use crate::core::copies::Went;
    let mut b = open(to).await?;
    let t = now(&mut b, c).await?.ok_or("This copy is not renewed any more.")?;
    if t.went != Went::Running {
        return Ok(None);
    }
    // (one that waits in line has no program yet)
    if let Some(job) = waiting(&mut b, t.id).await? {
        b.call("core.job_abort", json!([job])).await?;
        return Ok(Some(chrono::Utc::now().timestamp_millis()));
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
    if r.is_err() {
        match what_runs(&mut b, &id).await {
            Ok(list) => log::warn!("copy: {} does not end. What runs there:\n{list}", c.id),
            Err(why) => log::warn!("copy: {} does not end, and what runs there is not known: {why}", c.id),
        }
    }
    // (the connection may be what failed)
    if b.call("cronjob.delete", json!([id])).await.is_err() {
        if let Err(why) = async { open(to).await?.call("cronjob.delete", json!([id])).await }.await {
            log::warn!("copy: the task that stops one is still there, turned off: {why}");
        }
    }
    r
}

/// The job of a replication that has not begun.
async fn waiting(b: &mut Session, task: i64) -> Said<Option<Value>> {
    let all = b.rows::<Value>("replication.query", json!([[["id", "=", task]]])).await?;
    Ok(all.into_iter().find(|v| v["id"] == task && v["job"]["state"] == "WAITING").map(|v| v["job"]["id"].clone()).filter(|id| id.is_i64()))
}

async fn what_runs(b: &mut Session, job: &Value) -> Said<String> {
    b.call("cronjob.update", json!([job, { "command": LIST, "stdout": false }])).await?;
    let run = b.call("cronjob.run", json!([job, false])).await?;
    b.wait(run.clone(), std::time::Duration::from_secs(30)).await?;
    let all = b.rows::<Value>("core.get_jobs", json!([[["id", "=", run]]])).await?;
    Ok(all.first().and_then(|j| j["logs_excerpt"].as_str()).unwrap_or("nothing").to_string())
}

async fn until_it_ends(b: &mut Session, c: &Copy, job: &Value, limit: std::time::Duration) -> Said<Option<i64>> {
    use crate::core::copies::Went;
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        // (it stays as long as TrueNAS starts the copy again, so what is true after it is the end)
        let run = b.call("cronjob.run", json!([job, false])).await?;
        // (the command fails when the program is still there, whatever TrueNAS shows for the copy)
        if let Err(why) = b.wait(run, std::time::Duration::from_secs(150)).await {
            log::warn!("copy: the command that stops {} did not get through: {why}", c.id);
            break;
        }
        match now(b, c).await? {
            Some(t) if t.went == Went::Running => log::info!("copy: {} runs after a round of stopping", c.id),
            Some(t) if t.went == Went::Bad => return Ok(Some(t.at.unwrap_or_default())),
            _ => return Ok(None),
        }
    }
    Err("It could not be stopped: the TrueNAS goes on copying. The logs under Settings > Crawlspace have what runs there.".into())
}

/// Another hour, or older versions for longer or shorter.
pub async fn change(from: &Nas, to: &Nas, c: &Copy, days: u32, hour: u32) -> Said<()> {
    let (mut a, mut b) = (open(from).await?, open(to).await?);
    let t = now(&mut b, c).await?.ok_or("This copy is not renewed any more.")?;
    let o = Order { source: t.source, pool: String::new(), days, hour, into: None };
    let form = with(snapshots(&o), !t.off);
    let all = a.rows::<Value>("pool.snapshottask.query", json!([])).await?;
    let night = all.iter().any(|t| t["dataset"] == o.source.as_str() && t["naming_schema"] == crate::core::health::NIGHT && t["enabled"] == true);
    match tasks_of(&mut a, &o.source).await?.first() {
        // (the backup takes the nightly snapshots of the dataset)
        None if night => crate::net::nas::plan_night(&mut a, &o.source, Some(Keep { days, hour })).await.map(|_| Value::Null)?,
        Some(id) => a.call("pool.snapshottask.update", json!([id, form])).await?,
        // (somebody deleted it, so nothing new would be copied)
        None => a.call("pool.snapshottask.create", json!([form])).await?,
    };
    b.call("replication.update", json!([t.id, { "schedule": schedule("15", hour), "lifetime_value": days, "lifetime_unit": "DAY" }])).await.map(|_| ())
}

fn with(mut form: Value, on: bool) -> Value {
    form["enabled"] = json!(on);
    form
}

/// Leaves everything as it is set up, but lets it rest, or go on. `shared`: another TrueNAS copies
/// the same dataset, so its snapshots go on. Gives back what is good to know.
pub async fn turn(from: Option<&Nas>, to: &Nas, c: &Copy, shared: bool, on: bool) -> Said<String> {
    let mut b = open(to).await?;
    let t = now(&mut b, c).await?.ok_or("This copy is not renewed any more.")?;
    // (TrueNAS shows it as off at once then, but goes on copying)
    if !on && t.went == crate::core::copies::Went::Running {
        return Err("It is being copied now. Stop that first, then turn it off.".into());
    }
    let source = async {
        let mut a = open(from.ok_or("It is not connected.")?).await?;
        let all = tasks_of(&mut a, &t.source).await?;
        for id in &all {
            a.call("pool.snapshottask.update", json!([id, { "enabled": on }])).await?;
        }
        if on && all.is_empty() {
            let o = Order { source: t.source.clone(), pool: String::new(), days: t.days, hour: t.hour, into: None };
            a.call("pool.snapshottask.create", json!([snapshots(&o)])).await?;
        }
        Said::Ok(())
    };
    // (on: without new snapshots there would be nothing to copy)
    let note = if on {
        source.await.map_err(|why| format!("{} has to take snapshots for it again. {why}", t.host))?;
        String::new()
    } else if shared {
        String::new()
    } else {
        source.await.err().map(|_| format!("It is turned off. {} could not be reached and still takes a snapshot of {} each night.", t.host, t.source)).unwrap_or_default()
    };
    b.call("replication.update", json!([t.id, { "enabled": on }])).await?;
    Ok(note)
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
/// snapshots go on. `keep`: the source goes on with a snapshot each night, and each stays for so many
/// days. Gives back what is good to know.
pub async fn stop(from: Option<&Nas>, to: &Nas, c: &Copy, shared: bool, keep: Option<Keep>) -> Said<String> {
    let mut b = open(to).await?;
    let Some(t) = now(&mut b, c).await? else { return Ok(String::new()) };
    if t.went == crate::core::copies::Went::Running {
        return Err("It is being copied now. Wait until that is done.".into());
    }
    // (first of all, so that no night is without one)
    if let (Some(from), Some(_)) = (from, keep) {
        crate::net::nas::plan_night(&mut *open(from).await?, &t.source, keep).await.map_err(|why| format!("The snapshot schedule could not be kept, so nothing was changed. {why}"))?;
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

/// One snapshot each night is enough: when the user keeps one anyway, the backups take that one and
/// have none of their own. Without it, they get their own again. A backup whose first copy is not
/// through, or that runs, is left alone until later.
async fn settle(from: &Nas, source: &str, all: &[(std::sync::Arc<Nas>, String)]) -> Said<()> {
    use crate::core::{copies::Went, health::NIGHT};
    let mut a = open(from).await?;
    let plans = a.rows::<Value>("pool.snapshottask.query", json!([])).await?;
    let hour = |v: &Value| v["schedule"]["hour"].as_str().and_then(|h| h.parse::<u32>().ok());
    let night = plans.iter().find(|t| t["dataset"] == source && t["naming_schema"] == NIGHT && t["enabled"] == true).and_then(hour);
    let (mut on, mut ready) = (vec![], true);
    for (to, id) in all {
        let mut b = open(to).await?;
        for v in b.rows::<Value>("replication.query", json!([])).await? {
            let Some((_, t)) = task(&v).filter(|(goal, t)| goal == id && !t.off) else { continue };
            // (it has to be there before the copy is made)
            ready &= t.whole && t.went != Went::Running && night.is_some_and(|n| n <= t.hour);
            on.push((to, t, v["naming_schema"].as_array().is_some_and(|all| all.iter().any(|s| s == NIGHT))));
        }
    }
    let Some((_, first, _)) = on.first() else { return Ok(()) };
    let own: Vec<&Value> = plans.iter().filter(|t| t["dataset"] == source && t["naming_schema"] == SCHEMA).collect();
    if ready {
        for (to, t, _) in on.iter().filter(|o| !o.2) {
            open(to).await?.call("replication.update", json!([t.id, { "naming_schema": [SCHEMA, NIGHT] }])).await?;
        }
        // (only now, as the backups have the other one)
        if !own.is_empty() {
            no_more(Some(from), source).await?;
        }
    } else if own.is_empty() {
        let days = on.iter().map(|o| o.1.days).max().unwrap_or(first.days);
        let hour = on.iter().map(|o| o.1.hour).min().unwrap_or(first.hour);
        a.call("pool.snapshottask.create", json!([snapshots(&Order { source: source.into(), pool: String::new(), days, hour, into: None })])).await?;
    }
    Ok(())
}

/// Deletes the snapshots of a dataset that its copies needed once and that are too old now. `all`:
/// every copy of it, and where it is. Says how many went.
pub async fn tidy(from: &Nas, source: &str, all: &[(std::sync::Arc<Nas>, String)], days: u32) -> Said<usize> {
    settle(from, source, all).await?;
    let mut copies = vec![];
    for (on, id) in all {
        copies.push(on.versions(id).await?);
    }
    let old = crate::core::health::left_behind(&from.versions(source).await?, &copies, days, chrono::Utc::now().timestamp());
    Ok(if old.is_empty() { 0 } else { from.drop_versions(&old).await.0 })
}

/// Makes the copy a dataset like any other, for when the first one is gone. `id`: what it is called
/// then.
pub async fn take(from: Option<&Nas>, to: &Nas, c: &Copy, shared: bool, id: &str) -> Said<String> {
    let mut b = open(to).await?;
    let ask = json!([[["dataset", "=", c.id]], { "limit": 1 }]);
    if snapshots_of(&mut b, ask).await?.is_empty() {
        return Err("There is no whole copy yet.".into());
    }
    // (never into something that is there)
    let taken = b.rows::<Value>("pool.dataset.query", json!([[], { "extra": { "flat": true, "properties": [] } }])).await?;
    let taken: Vec<String> = taken.iter().filter_map(|d| d["id"].as_str()).filter(|d| *d != c.id).map(String::from).collect();
    if !is_free(id, &taken) {
        return Err(format!("There is a dataset called {id} already. Pick another name."));
    }
    // (first of all, so that the next night does not take back what is changed from now on)
    let note = stop(from, to, c, shared, None).await?;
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

/// Deletes a copy that is not renewed any more, with its share and its snapshots.
pub async fn erase(to: &Nas, c: &Copy) -> Said<()> {
    let mut b = open(to).await?;
    if now(&mut b, c).await?.is_some() {
        return Err("This backup has not ended, so its copy stays.".into());
    }
    if !crate::core::copies::is_inside(&c.id) {
        return Err(format!("{} is no copy of Crawlspace, so it stays.", c.id));
    }
    let all = b.rows::<Value>("pool.dataset.query", json!([[], { "extra": { "flat": true, "properties": [] } }])).await?;
    if let Some(inside) = all.iter().filter_map(|d| d["id"].as_str()).find(|d| d.starts_with(&format!("{}/", c.id))) {
        return Err(format!("There is another dataset in it, {inside}. Delete that first."));
    }
    if !c.path.is_empty() {
        share(to, c, false).await?;
    }
    // (its snapshots go with it)
    b.call("pool.dataset.delete", json!([c.id, { "recursive": true, "force": false }])).await.map(|_| ())
}

/// The snapshots on a TrueNAS that were made for backups and that none needs any more. `backed`: the
/// datasets that have a backup now. `ended`: the other copies, with the dataset that each is of.
pub async fn leftovers(from: &Nas, backed: &[String], ended: &[(String, std::sync::Arc<Nas>, String)]) -> Said<Vec<crate::core::health::Version>> {
    let mut each: std::collections::BTreeMap<String, Vec<crate::core::health::Version>> = Default::default();
    for v in from.versions_named("crawlspace-").await? {
        if !backed.iter().any(|b| b == v.dataset()) {
            each.entry(v.dataset().into()).or_default().push(v);
        }
    }
    let mut out = vec![];
    for (source, first) in each {
        let mut copies = vec![];
        for (_, on, id) in ended.iter().filter(|e| e.0 == source) {
            copies.push(on.versions(id).await?);
        }
        out.extend(crate::core::health::leftover(&first, &copies));
    }
    Ok(out)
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

    #[tokio::test]
    async fn deletes_only_a_copy_that_has_ended() {
        let did: Log = Arc::default();
        let seen = did.clone();
        let to = server(move |method, p| {
            Ok(match method {
                "pool.dataset.query" => json!([{ "id": "store/backups/nas-a" }, { "id": "store/backups/nas-b" }, { "id": "store/backups/nas-b/in" }]),
                "pool.dataset.delete" => {
                    seen.lock().unwrap().push((method.into(), p[0].clone()));
                    json!(true)
                }
                "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                _ => json!([]),
            })
        })
        .await;
        let copy = |id: &str| Copy { id: id.into(), ..Default::default() };
        assert!(erase(&to, &copy("store/mine")).await.is_err());
        assert!(erase(&to, &copy("store/backups/nas-b")).await.is_err());
        assert_eq!(erase(&to, &copy("store/backups/nas-a")).await, Ok(()));
        assert_eq!(*did.lock().unwrap(), [("pool.dataset.delete".to_string(), json!("store/backups/nas-a"))]);
    }

    /// The TrueNAS with the files (`first`) or the one for the copy. It writes down what it is told to
    /// change, and refuses `fails`.
    async fn nas(first: bool, fails: &'static str, tasks: Value) -> (Nas, Log) {
        nas_with(first, fails, tasks, |_| json!([{ "id": "x" }])).await
    }

    async fn nas_with(first: bool, fails: &'static str, tasks: Value, snaps: impl Fn(&str) -> Value + Send + Sync + 'static) -> (Nas, Log) {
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
                "pool.snapshot.query" => snaps(p[0][0][2].as_str().unwrap_or_default()),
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
        Order { source: "tank/photos".into(), pool: "pool".into(), days: 30, hour: 2, into: None }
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

    /// Each in a session of its own, with a shell around it and an ssh before it. It never listens
    /// to TERM and ends with its input, or not even then.
    #[cfg(target_os = "linux")]
    fn try_of_truenas(deaf: bool, n: &str) -> std::process::Command {
        let mut c = std::process::Command::new("setsid");
        // (the title, as perl shows its own script in the command: $0 sets all of it)
        let zfs = format!("perl -e '$0=\"zfs recv -s -F -x mountpoint {n}\"; $SIG{{TERM}}=\"IGNORE\"; sysread STDIN, $b, 1; sleep 60 if {}'", deaf as u8);
        c.args(["-w", "sh", "-c", &format!("perl -e '$0=\"ssh\"; sleep 61' | {zfs}; exit 7")]);
        c
    }

    /// With the real pkill: the ssh of a copy goes, and its shell sees the end. One that does not
    /// end even then goes by force. Those of other copies stay.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_command_finds_it() {
        use std::process::Command;
        let name = format!("pool{}/backups/nas-my.photos", std::process::id());
        let names = [name.clone(), name.clone(), format!("{name}-2"), format!("other/{name}"), format!("{name} b"), name.replace("my.", "my-")];
        let mut all: Vec<_> = names.iter().enumerate().map(|(i, n)| try_of_truenas(i == 0, n).spawn().unwrap()).collect();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let quick = ends(&name).unwrap().replace(&QUIET.to_string(), "3");
        let done = Command::new("sh").args(["-c", &quick]).status().unwrap().success();
        let gone: Vec<_> = all.iter_mut().map(|c| c.try_wait().unwrap().map(|s| s.code() == Some(7))).collect();
        let _ = Command::new("pkill").args(["-KILL", "-f", &format!("^zfs recv .*{}", std::process::id())]).status();
        for c in &mut all {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert!(done);
        assert_eq!(gone, [Some(false), Some(true), None, None, None, None]);
    }

    /// The same waits as in the log of a real TrueNAS: 1, 2, 4 and 8 seconds, then it gives up.
    #[cfg(target_os = "linux")]
    #[test]
    fn it_outlasts_the_tries_of_truenas() {
        let name = format!("again{}/backups/x", std::process::id());
        let n = name.clone();
        let nas = std::thread::spawn(move || {
            for wait in [1, 2, 4, 8, 0] {
                assert!(!try_of_truenas(false, &n).status().unwrap().success());
                std::thread::sleep(std::time::Duration::from_secs(wait));
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        let start = std::time::Instant::now();
        assert!(std::process::Command::new("sh").args(["-c", &ends(&name).unwrap()]).status().unwrap().success());
        assert!(nas.is_finished() && start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    }

    #[tokio::test]
    async fn goes_on_with_a_copy_that_is_there() {
        let o = Order { into: Some("pool/backups/127-photos".into()), ..order() };
        // (what the two have: the names after the @)
        let serve = |first: &'static str, second: &'static str| async move {
            let with = |s: &'static str| move |id: &str| json!(s.split(' ').filter(|n| !n.is_empty()).map(|n| json!({ "id": format!("{id}@{n}") })).collect::<Vec<_>>());
            (nas_with(true, "", json!([]), with(first)).await, nas_with(false, "", json!([]), with(second)).await)
        };
        // one that was never through, and one that was
        for both in [("crawlspace-1", ""), ("crawlspace-1 crawlspace-2", "crawlspace-1")] {
            let ((a, _), (b, lb)) = serve(both.0, both.1).await;
            start(&a, &b, &o).await.unwrap();
            let all = lb.lock().unwrap().clone();
            let made = all.iter().find(|c| c.0 == "replication.create").unwrap();
            assert_eq!((&made.1[0]["target_dataset"], &made.1[0]["allow_from_scratch"]), (&json!("pool/backups/127-photos"), &json!(false)));
            assert!(all.iter().any(|c| c.0 == "replication.run"));
        }
        for both in [("auto-1", ""), ("crawlspace-2", "crawlspace-1")] {
            let ((a, la), (b, lb)) = serve(both.0, both.1).await;
            assert!(start(&a, &b, &o).await.unwrap_err().contains("can't go on"));
            assert!(names(&la).is_empty() && names(&lb).is_empty());
        }
    }

    #[tokio::test]
    async fn knows_one_that_was_ended_during_the_first_time() {
        let look = |snaps: Value, at: Result<&'static str, &'static str>| async move {
            let b = server(move |m, _| {
                Ok(match m {
                    "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                    "pool.snapshot.query" => snaps.clone(),
                    "filesystem.statfs" => match at {
                        Ok(of) => json!({ "source": of }),
                        Err(why) => return Err(json!({ "code": -32001, "data": { "reason": why } })),
                    },
                    _ => json!("pong"),
                })
            })
            .await;
            is_unfinished(&mut *open(&b).await.unwrap(), "pool/backups/nas-photos", "/mnt/pool/backups/nas-photos").await
        };
        assert!(look(json!([]), Ok("pool/backups")).await);
        assert!(look(json!([]), Err("[ENOENT] Path not found.")).await);
        // somebody made it there, or it is whole, or nothing is known
        assert!(!look(json!([]), Ok("pool/backups/nas-photos")).await);
        assert!(!look(json!([{ "id": "x" }]), Ok("pool/backups")).await);
        assert!(!look(json!([]), Err("[EPERM] Not allowed")).await);
    }

    #[tokio::test]
    async fn one_snapshot_each_night_serves_both() {
        use crate::core::health::NIGHT;
        // (what the first one keeps, and how the copy is)
        let run = |night: bool, own: bool, naming: Value, state: &'static str| async move {
            let la: Log = Arc::default();
            let seen = la.clone();
            let plan = |id, schema: &str, hour: &str| json!({ "id": id, "dataset": "tank/photos", "naming_schema": schema, "enabled": true, "schedule": { "hour": hour } });
            let plans: Vec<Value> = [night.then(|| plan(22, NIGHT, "1")), own.then(|| plan(21, SCHEMA, "2"))].into_iter().flatten().collect();
            let a = server(move |m, p| {
                Ok(match m {
                    "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                    "core.ping" => json!("pong"),
                    "pool.snapshottask.query" => json!(plans),
                    _ => {
                        seen.lock().unwrap().push((m.into(), p.clone()));
                        json!(true)
                    }
                })
            })
            .await;
            let mut all = one(state);
            all[0]["naming_schema"] = naming;
            let (b, lb) = nas(false, "", all).await;
            settle(&a, "tank/photos", &[(Arc::new(b), "pool/backups/nas-photos".into())]).await.unwrap();
            let both = [la.lock().unwrap().clone(), lb.lock().unwrap().clone()].concat();
            both
        };
        // both: the backup takes the other one, and its own plan ends
        let did = run(true, true, json!([SCHEMA]), "FINISHED").await;
        assert_eq!(did, [("pool.snapshottask.delete".to_string(), json!([21, { "fixate_removal_date": true }])), ("replication.update".into(), json!([3, { "naming_schema": [SCHEMA, NIGHT] }]))]);
        // it is like that already, or there is only the one of the backup, or it runs
        assert!(run(true, false, json!([SCHEMA, NIGHT]), "FINISHED").await.is_empty());
        assert!(run(false, true, json!([SCHEMA]), "FINISHED").await.is_empty());
        assert!(run(true, true, json!([SCHEMA]), "RUNNING").await.is_empty());
        // the user keeps none any more: the backup needs its own again
        let did = run(false, false, json!([SCHEMA, NIGHT]), "FINISHED").await;
        assert_eq!((did.len(), did[0].0.as_str(), &did[0].1[0]["naming_schema"]), (1, "pool.snapshottask.create", &json!(SCHEMA)));
    }

    #[tokio::test]
    async fn the_snapshot_schedule_can_stay_without_the_backup() {
        let c = Copy { id: "pool/backups/nas-photos".into(), ..Default::default() };
        for keep in [None, Some(Keep { days: 30, hour: 2 })] {
            let ((a, la), (b, lb)) = (nas(true, "", json!([])).await, nas(false, "", one("FINISHED")).await);
            assert_eq!(stop(Some(&a), &b, &c, false, keep).await, Ok(String::new()));
            assert_eq!(names(&lb), ["replication.delete"]);
            let did = la.lock().unwrap().clone();
            assert_eq!(did.last().unwrap(), &("pool.snapshottask.delete".to_string(), json!([21, { "fixate_removal_date": true }])));
            assert_eq!(did.len(), 1 + keep.is_some() as usize);
            if keep.is_some() {
                assert_eq!((&did[0].1[0]["naming_schema"], &did[0].1[0]["lifetime_value"]), (&json!(crate::core::health::NIGHT), &json!(30)));
            }
        }
    }

    #[tokio::test]
    async fn rests_and_goes_on() {
        let c = Copy { id: "pool/backups/nas-photos".into(), ..Default::default() };
        let ((a, la), (b, lb)) = (nas(true, "", json!([])).await, nas(false, "", one("FINISHED")).await);
        let calls = |l: &Log| { let all: Vec<_> = l.lock().unwrap().drain(..).filter(|c| c.0.ends_with(".update")).collect(); all };
        assert_eq!(turn(Some(&a), &b, &c, false, false).await, Ok(String::new()));
        assert_eq!(calls(&la), [("pool.snapshottask.update".to_string(), json!([21, { "enabled": false }]))]);
        assert_eq!(calls(&lb), [("replication.update".to_string(), json!([3, { "enabled": false }]))]);
        // another TrueNAS still needs the snapshots
        turn(Some(&a), &b, &c, true, false).await.unwrap();
        assert!(calls(&la).is_empty() && calls(&lb).len() == 1);
        turn(Some(&a), &b, &c, true, true).await.unwrap();
        assert!(calls(&la).len() == 1 && calls(&lb).len() == 1);
        // the first one is away: off works, on does not
        assert!(turn(None, &b, &c, false, false).await.unwrap().contains("still takes a snapshot"));
        calls(&lb);
        assert!(turn(None, &b, &c, false, true).await.is_err() && calls(&lb).is_empty());
        // while it runs it would only look turned off
        let (b, lb) = nas(false, "", one("RUNNING")).await;
        assert!(turn(Some(&a), &b, &c, false, false).await.unwrap_err().contains("Stop that first"));
        assert!(calls(&la).is_empty() && calls(&lb).is_empty());
    }

    #[tokio::test]
    async fn one_that_waits_is_called_off() {
        let l: Log = Arc::default();
        let seen = l.clone();
        let b = server(move |m, p| {
            Ok(match m {
                "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                "core.ping" => json!("pong"),
                "replication.query" => {
                    let mut all = one("PENDING");
                    all[0]["job"] = json!({ "id": 31, "state": "WAITING" });
                    all
                }
                _ => {
                    seen.lock().unwrap().push((m.into(), p.clone()));
                    json!(true)
                }
            })
        })
        .await;
        let c = Copy { id: "pool/backups/nas-photos".into(), ..Default::default() };
        assert!(halt(&b, &c, std::time::Duration::from_secs(5)).await.unwrap().is_some());
        assert_eq!(*l.lock().unwrap(), [("core.job_abort".to_string(), json!([31]))]);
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
        assert!(halt(&b, &c, std::time::Duration::from_millis(1)).await.unwrap_err().contains("could not be stopped"));
        assert_eq!(names(&l).last().unwrap(), "cronjob.delete");
    }

    /// Seen on a real TrueNAS: the copy shows as ended while its program goes on.
    #[tokio::test]
    async fn believes_the_program_and_not_what_truenas_shows() {
        let l: Log = Arc::default();
        let seen = l.clone();
        let b = server(move |m, p| {
            let ran = seen.lock().unwrap().iter().any(|c| c.0 == "cronjob.run");
            Ok(match m {
                "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
                "core.ping" => json!("pong"),
                "cronjob.query" => json!([]),
                "core.get_jobs" => json!([{ "id": 9, "state": "FAILED", "error": "exited with 1 (non-zero) exit status" }]),
                "replication.query" => one(if ran { "ERROR" } else { "RUNNING" }),
                _ => {
                    seen.lock().unwrap().push((m.into(), p.clone()));
                    json!({ "id": 9 })
                }
            })
        })
        .await;
        let c = Copy { id: "pool/backups/nas-photos".into(), ..Default::default() };
        assert!(halt(&b, &c, std::time::Duration::from_secs(5)).await.unwrap_err().contains("could not be stopped"));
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
