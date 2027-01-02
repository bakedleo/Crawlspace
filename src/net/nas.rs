//! TrueNAS Scale, through the API of its own web page: JSON-RPC in a web socket. A
//! connection stays signed in for the next job, as TrueNAS lets an address sign in 20 times a minute
//! only, its own web page included. Nothing is asked twice when one is lost half way.

use crate::core::accounts::Files;
use crate::core::health::{self, Version, Keep};
use crate::core::nas::{SERVERS, changes, has_key, Change, Dataset, Nfs, Person, Reading, Smb, Wish};
use crate::core::watch::Space;
use crate::core::rights::{Acl, Group, Level, Member, Rights, Who};
use crate::net::tls::{pinned_config, PinState};
use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::WebSocketStream;

trait Line: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Line for T {}

/// How to sign in.
#[derive(Clone)]
pub enum Secret {
    Password(String),
    Key(String),
}

impl Secret {
    /// A key of TrueNAS is a number, a dash and 64 letters and digits.
    pub fn typed(t: &str) -> Secret {
        let t = t.trim();
        let key = t.split_once('-').is_some_and(|(n, k)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && k.len() == 64 && k.chars().all(|c| c.is_ascii_alphanumeric()));
        if key {
            Secret::Key(t.into())
        } else {
            Secret::Password(t.into())
        }
    }
}

pub struct Nas {
    /// Host or host:port.
    address: String,
    user: String,
    secret: Secret,
    pins: Arc<Mutex<PinState>>,
    /// Without TLS, for the tests.
    plain: bool,
    idle: Idle,
}

/// Connections that are signed in and that nobody uses now.
type Idle = Arc<Mutex<Vec<(Instant, Session)>>>;

/// How long one is kept for the next job.
const KEEP: Duration = Duration::from_secs(300);

/// A connection for one job. After that it is there for the next one, if nothing is left half way.
pub struct Lent {
    session: Option<Session>,
    idle: Idle,
}

impl std::ops::Deref for Lent {
    type Target = Session;
    fn deref(&self) -> &Session {
        self.session.as_ref().expect("lent")
    }
}

impl std::ops::DerefMut for Lent {
    fn deref_mut(&mut self) -> &mut Session {
        self.session.as_mut().expect("lent")
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        if let Some(s) = self.session.take().filter(|s| !s.open_call) {
            if let Ok(mut idle) = self.idle.lock() {
                idle.retain(|(at, _)| at.elapsed() < KEEP);
                idle.push((Instant::now(), s));
            }
        }
    }
}

/// A connection that is signed in.
pub struct Session {
    user: String,
    socket: WebSocketStream<Box<dyn Line>>,
    last: u64,
    /// A call was sent and has no answer, so nobody else gets this connection.
    open_call: bool,
}

pub(super) type Said<T> = Result<T, String>;

const TOO_OFTEN: &str = "The TrueNAS lets one PC sign in only 20 times a minute, its own web page included. Wait a minute, and try again.";

/// For work on every file of a dataset.
const LONG: Duration = Duration::from_secs(24 * 3600);

/// The name of a person or group while a new one takes its place.
fn old_name(name: &str) -> String {
    format!("{}-old", name.chars().take(27).collect::<String>())
}

/// Something about users, groups and their rights. (No Debug: there can be a password in it.)
#[derive(Clone)]
pub enum Deed {
    /// In one dataset, also for the files that are in it, after a snapshot. Servers keep what they
    /// have, and get what their shares need.
    Rights(String, Vec<(Who, Level)>),
    /// Somebody who signs in to SMB shares or, without that, only owns files. Made with this
    /// number if it is not there. All other groups that it is in stay.
    Person { name: String, full_name: String, uid: i64, smb: bool, password: String, join: Vec<Join>, leave: Vec<String> },
    DropPerson(String),
    /// A group with its people. Made with this number if it is not there. People who are not on
    /// this TrueNAS are left out, and the others in it stay.
    Team { group: Join, join: Vec<String>, leave: Vec<String> },
    DropTeam(String),
    /// The same as the person or the group in it, which gets the number there in place of the one
    /// it has. The datasets let it do what they did before.
    Renumber(Box<Deed>),
    /// A new list for each of these datasets, also for what is in it, after a snapshot. The
    /// servers get what their shares need.
    Reset(Vec<String>, Vec<(Who, Level)>),
    /// One after another. The rest is not done when a person or a group could not be changed, and
    /// goes on when it is only one of the datasets.
    Several(Vec<Deed>),
}

/// A group by its name, and the number that it gets where it is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    pub name: String,
    pub gid: i64,
}

/// Asks without signing in whether a TrueNAS answers at this name. Nothing is sent to it but the
/// request.
pub async fn is_there(address: &str) -> bool {
    let http = reqwest::Client::builder().use_preconfigured_tls((*pinned_config(Arc::default())).clone()).no_proxy().timeout(Duration::from_secs(6)).redirect(reqwest::redirect::Policy::none()).build().expect("http client");
    match http.get(format!("https://{address}/api/versions")).send().await {
        Ok(a) if a.status().is_success() => a.json::<Vec<String>>().await.is_ok_and(|v| v.iter().any(|v| v.starts_with('v'))),
        _ => false,
    }
}

impl Nas {
    pub fn new(address: &str, user: &str, secret: Secret, pins: Arc<Mutex<PinState>>) -> Nas {
        Nas { address: address.into(), user: user.into(), secret, pins, plain: false, idle: Arc::default() }
    }

    async fn line(&self) -> Said<Box<dyn Line>> {
        let (host, port) = self.address.split_once(':').map_or((self.address.as_str(), 443), |(h, p)| (h, p.parse().unwrap_or(443)));
        let tcp = tokio::time::timeout(Duration::from_secs(6), tokio::net::TcpStream::connect((host, port))).await;
        let Ok(Ok(tcp)) = tcp else { return Err(format!("{host} does not answer.")) };
        if self.plain {
            return Ok(Box::new(tcp));
        }
        self.pins.lock().unwrap().changed = false;
        let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| "This DNS name does not look right.".to_string())?;
        let tls = tokio_rustls::TlsConnector::from(pinned_config(self.pins.clone())).connect(name, tcp);
        match tokio::time::timeout(Duration::from_secs(10), tls).await {
            Ok(Ok(t)) => Ok(Box::new(t)),
            _ if self.pins.lock().unwrap().changed => Err("The certificate of the TrueNAS has changed. If you expected that, remove the connection and add it again.".into()),
            other => {
                log::info!("TrueNAS: no TLS: {:?}", other.map(|r| r.err().map(|e| e.to_string())));
                Err(format!("{host} does not answer as a TrueNAS."))
            }
        }
    }

    /// A connection that is signed in: one from before, or a new one.
    pub async fn open(&self) -> Said<Lent> {
        let lent = |s| Lent { session: Some(s), idle: self.idle.clone() };
        loop {
            let last = self.idle.lock().ok().and_then(|mut i| i.pop());
            let Some((at, mut s)) = last else { break };
            // (the TrueNAS may have been started again, or this PC slept)
            if at.elapsed() < KEEP && tokio::time::timeout(Duration::from_secs(3), s.call("core.ping", json!([]))).await.is_ok_and(|a| a.is_ok()) {
                return Ok(lent(s));
            }
        }
        match self.sign_in().await {
            // (with a password, somebody sits there and waits for an answer)
            Err(e) if e == TOO_OFTEN && matches!(self.secret, Secret::Key(_)) => {
                log::info!("TrueNAS: too many sign-ins, trying again in a minute");
                tokio::time::sleep(if self.plain { Duration::from_millis(50) } else { Duration::from_secs(61) }).await;
                self.sign_in().await.map(lent)
            }
            s => s.map(lent),
        }
    }

    async fn sign_in(&self) -> Said<Session> {
        let line = self.line().await?;
        let host = &self.address;
        let url = format!("{}://{host}/api/current", if self.plain { "ws" } else { "wss" });
        let joined = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::client_async(url, line)).await;
        let socket = match joined {
            Ok(Ok((s, _))) => s,
            Ok(Err(tungstenite::Error::Http(a))) => {
                log::info!("TrueNAS: {} for the web socket", a.status());
                return Err("This is not a TrueNAS that Crawlspace can use. It needs TrueNAS 25.04 or later.".into());
            }
            _ => return Err(format!("{host} does not answer as a TrueNAS.")),
        };
        let mut s = Session { user: self.user.clone(), socket, last: 0, open_call: false };
        let form = match &self.secret {
            Secret::Password(p) => json!({ "mechanism": "PASSWORD_PLAIN", "username": self.user, "password": p }),
            Secret::Key(k) => json!({ "mechanism": "API_KEY_PLAIN", "username": self.user, "api_key": k }),
        };
        let said = s.call("auth.login_ex", json!([form])).await?;
        match (said["response_type"].as_str().unwrap_or_default(), &self.secret) {
            ("SUCCESS", _) => Ok(s),
            ("OTP_REQUIRED", _) => Err("This user signs in with a second factor. Make an API key for it on the web page of the TrueNAS, and paste that here in place of the password.".into()),
            ("AUTH_ERR" | "EXPIRED", Secret::Password(_)) => Err("The TrueNAS does not take this user name and password.".into()),
            ("AUTH_ERR" | "EXPIRED", Secret::Key(_)) => Err("The TrueNAS does not take the key of Crawlspace any more. Remove the connection and add it again.".into()),
            (other, _) => {
                log::warn!("TrueNAS: sign-in: {other}");
                Err("The TrueNAS wants to sign in in a way that Crawlspace does not know.".into())
            }
        }
    }

    /// Makes a key for the app, so that the password need not be kept.
    pub async fn make_key(&self, name: &str) -> Said<String> {
        if let Secret::Key(k) = &self.secret {
            self.open().await?;
            return Ok(k.clone());
        }
        let mut s = self.open().await?;
        let made = s.call("api_key.create", json!([{ "name": name, "username": self.user }])).await?;
        made["key"].as_str().map(String::from).ok_or_else(|| "The TrueNAS did not give an API key. Make one on its web page, and paste it here in place of the password.".into())
    }

    pub async fn read(&self) -> Said<Reading> {
        self.open().await?.read(&self.user).await
    }

    /// Writes on the shares that Crawlspace made before it did that what they are for. Nothing else
    /// of them changes, and what could not be written is tried again the next time.
    pub async fn describe(&self, r: &mut Reading) {
        let all = r.undescribed();
        if all.is_empty() {
            return;
        }
        let Ok(mut s) = self.open().await else { return };
        for one in all {
            match s.call("sharing.nfs.update", json!([one.id, { "comment": one.comment }])).await {
                Ok(_) => r.nfs.iter_mut().filter(|o| o.id == one.id).for_each(|o| o.comment = one.comment.clone()),
                Err(why) => return log::warn!("TrueNAS: a description was not written: {why}"),
            }
        }
    }

    /// How warm the drives are, as far as they tell.
    pub async fn temperatures(&self, drives: &[String]) -> Value {
        match self.open().await {
            Ok(mut s) => s.call("disk.temperatures", json!([drives])).await.unwrap_or_default(),
            Err(_) => Value::Null,
        }
    }

    /// Takes an alert off the list, also on its web page.
    pub async fn dismiss(&self, alert: &str) -> Said<Reading> {
        self.open().await?.call("alert.dismiss", json!([alert])).await?;
        self.read().await
    }

    /// Reads every file of a pool and repairs what is damaged. It goes on for hours by itself.
    pub async fn scrub(&self, pool: &str) -> Said<Reading> {
        let mut s = self.open().await?;
        let job = s.call("pool.scrub.scrub", json!([pool, "START"])).await?;
        // (the job lasts as long as the work: only its start is waited for)
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(if self.plain { 5 } else { 1000 })).await;
            let all = s.rows::<Value>("core.get_jobs", json!([[["id", "=", job]]])).await?;
            if let Some(j) = all.first().filter(|j| j["state"] == "FAILED") {
                return Err(format!("The check did not start. {}", j["error"].as_str().unwrap_or_default().chars().take(200).collect::<String>()));
            }
        }
        self.read().await
    }

    /// The older versions of a dataset, or of all of them when it is "": then only those that
    /// Crawlspace made before it changed something.
    pub async fn versions(&self, dataset: &str) -> Said<Vec<Version>> {
        if dataset.is_empty() { self.versions_named(health::BEFORE).await } else { self.find_versions(json!([["dataset", "=", dataset]]), |v| v.dataset() == dataset).await }
    }

    /// The snapshots of all datasets whose names begin like this.
    pub async fn versions_named(&self, begin: &str) -> Said<Vec<Version>> {
        self.find_versions(json!([["snapshot_name", "^", begin]]), |v| v.name().starts_with(begin)).await
    }

    async fn find_versions(&self, filter: Value, is: impl Fn(&Version) -> bool) -> Said<Vec<Version>> {
        let mut s = self.open().await?;
        let form = json!([filter, { "extra": { "properties": ["used", "creation"], "holds": true } }]);
        // (25.04 still has the older name for it)
        let all = match s.rows::<Value>("pool.snapshot.query", form.clone()).await {
            Err(why) => s.rows::<Value>("zfs.snapshot.query", form).await.map_err(|_| why)?,
            Ok(all) => all,
        };
        Ok(all.iter().filter_map(Version::read).filter(is).collect())
    }

    /// A snapshot of a dataset now, which stays until somebody deletes it.
    pub async fn take_snapshot(&self, dataset: &str) -> Said<()> {
        let mut s = self.open().await?;
        let form = json!([{ "dataset": dataset, "name": format!("manual-{}", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")) }]);
        // (25.04 has the older name)
        match s.call("pool.snapshot.create", form.clone()).await {
            Err(why) => s.call("zfs.snapshot.create", form).await.map(|_| ()).map_err(|_| why),
            Ok(_) => Ok(()),
        }
    }

    /// All pools are scrubbed on this day of the month, or not by themselves. 0: never.
    pub async fn plan_scrubs(&self, day: u32) -> Said<()> {
        let mut s = self.open().await?;
        let tasks = s.rows::<Value>("pool.scrub.query", json!([])).await?;
        // (TrueNAS leaves one out if the last was fewer days ago than the threshold, 35 by itself)
        let form = json!({ "threshold": 20, "enabled": true, "schedule": { "minute": "0", "hour": "6", "dom": day.to_string(), "month": "*", "dow": "*" } });
        for p in s.rows::<Value>("pool.query", json!([])).await? {
            let mut there = tasks.iter().filter(|t| t["pool"] == p["id"]);
            let first = there.next();
            for t in there.chain(first.filter(|_| day == 0)).filter(|t| t["enabled"] != false) {
                s.call("pool.scrub.update", json!([t["id"], { "enabled": false }])).await?;
            }
            match first {
                _ if day == 0 => {}
                Some(t) => _ = s.call("pool.scrub.update", json!([t["id"], form])).await?,
                None => {
                    let mut new = form.clone();
                    new["pool"] = p["id"].clone();
                    s.call("pool.scrub.create", json!([new])).await?;
                }
            }
        }
        Ok(())
    }

    /// Deletes older versions. The files as they are now stay. Says how many went, and why the
    /// first of the others did not.
    pub async fn drop_versions(&self, ids: &[String]) -> (usize, Option<String>) {
        let mut s = match self.open().await {
            Ok(s) => s,
            Err(why) => return (0, Some(why)),
        };
        let (mut gone, mut problem) = (0, None);
        // (a dataset has no @ in its name, so this can never be one)
        for id in ids.iter().filter(|i| i.split_once('@').is_some_and(|(d, n)| d.contains('/') && !n.is_empty() && !n.contains('@'))) {
            let done = match s.call("pool.snapshot.delete", json!([id])).await {
                Err(why) => s.call("zfs.snapshot.delete", json!([id])).await.map_err(|_| why),
                ok => ok,
            };
            match done {
                Ok(_) => gone += 1,
                Err(why) => {
                    log::info!("TrueNAS: an older version stays: {why}");
                    problem.get_or_insert(why);
                }
            }
        }
        (gone, problem)
    }

    /// Deletes the versions from before Crawlspace changed something, once they are old enough.
    pub async fn tidy(&self, days: u32) -> Said<usize> {
        if days == 0 {
            return Ok(0);
        }
        let old = health::too_old(&self.versions("").await?, days, chrono::Utc::now().timestamp());
        Ok(if old.is_empty() { 0 } else { self.drop_versions(&old).await.0 })
    }

    /// Keeps an older version of a dataset each night for so many days, or no longer. Those that are
    /// there still go when their time is over. The ones for a backup are not touched.
    pub async fn nightly(&self, datasets: &[String], keep: Option<Keep>) -> Said<Reading> {
        let mut s = self.open().await?;
        for d in datasets {
            plan_night(&mut s, d, keep).await.map_err(|why| if datasets.len() > 1 { format!("{d}: {why}") } else { why })?;
        }
        self.read().await
    }

    /// Deletes a dataset with all of its files, its shares first. One that has others in it stays.
    pub async fn delete_dataset(&self, id: &str) -> (Said<()>, Option<Reading>) {
        let work = async {
            let mut s = self.open().await?;
            let all = s.datasets().await?;
            let Some(d) = all.iter().find(|d| d.id == id).filter(|d| d.is_ours()) else { return Err("The TrueNAS has no such dataset any more.".to_string()) };
            if let Some(inside) = all.iter().find(|o| o.id.starts_with(&format!("{id}/"))) {
                return Err(format!("There is another dataset in it, {}. Delete that first.", inside.name()));
            }
            let path = d.path.clone();
            // (a share of a folder in it would be left without its files)
            let below = |p: &str| !path.is_empty() && (p.trim_end_matches('/') == path || p.starts_with(&format!("{path}/")));
            for share in s.rows::<Smb>("sharing.smb.query", json!([])).await?.into_iter().filter(|s| below(&s.path)) {
                s.call("sharing.smb.delete", json!([share.id])).await?;
            }
            for share in s.rows::<Nfs>("sharing.nfs.query", json!([])).await?.into_iter().filter(|s| below(&s.path)) {
                s.call("sharing.nfs.delete", json!([share.id])).await?;
            }
            // (ZFS keeps one that has snapshots otherwise. No other dataset is in it: see above)
            s.call("pool.dataset.delete", json!([id, { "recursive": true, "force": false }])).await?;
            // (the dataset is gone, so a plan for it only fails)
            for t in s.rows::<Value>("pool.snapshottask.query", json!([])).await.unwrap_or_default().iter().filter(|t| t["dataset"] == id && t["naming_schema"] == health::NIGHT) {
                let _ = s.call("pool.snapshottask.delete", json!([t["id"]])).await;
            }
            Ok(())
        };
        (work.await, self.read().await.ok())
    }

    pub(super) fn user(&self) -> &str {
        &self.user
    }

    /// Host, without a port.
    pub fn host(&self) -> &str {
        self.address.split(':').next().unwrap_or_default()
    }

    /// Takes back the key that the app made for itself.
    pub async fn drop_key(&self) {
        let Secret::Key(k) = &self.secret else { return };
        let Some(id) = k.split('-').next().and_then(|n| n.parse::<i64>().ok()) else { return };
        if let Ok(mut s) = self.open().await {
            // (the connection ends with the key, so the answer may not come)
            let _ = s.call("api_key.delete", json!([id])).await;
        }
    }

    pub async fn make_dataset(&self, id: &str, kind: &str) -> (Said<()>, Option<Reading>) {
        let made = async {
            let mut s = self.open().await?;
            s.call("pool.dataset.create", json!([{ "name": id, "type": "FILESYSTEM", "share_type": kind }])).await
        };
        (made.await.map(|_| ()), self.read().await.ok())
    }

    /// How many files each number has in these datasets, by path. ZFS counts them, so nothing has to
    /// be searched. What is in snapshots is not in it.
    pub async fn files(&self, paths: &[String]) -> Said<Vec<Files>> {
        let mut s = self.open().await?;
        let mut all = vec![];
        for dataset in paths.iter().filter_map(|p| p.strip_prefix("/mnt/")) {
            for kind in ["USER", "GROUP"] {
                let rows = s.rows::<Value>("pool.dataset.get_quota", json!([dataset, kind])).await?;
                all.extend(rows.iter().filter_map(|r| Some(Files { number: r["id"].as_i64()?, dataset: dataset.into(), files: r["obj_used"].as_i64()? })));
            }
        }
        Ok(all)
    }

    /// Lets one more server use a dataset, and turns NFS on for it if that is off: for this server
    /// alone.
    pub async fn allow(&self, path: &str, server: &str, write: bool) -> Said<()> {
        let r = self.read().await?;
        let path = path.trim_end_matches('/');
        let Some(d) = r.datasets.iter().find(|d| d.path == path) else { return Err("The TrueNAS has no dataset there any more. Press F5 and look again.".into()) };
        let mut w = Wish::of(&r, d);
        let off = !w.nfs;
        if off {
            (w.nfs, w.owner) = (true, r.usual_owner());
        }
        let named = |all: &[String]| all.iter().any(|h| h.eq_ignore_ascii_case(server));
        if w.all == Level::Change || named(&w.writers) || (!write && (w.all == Level::Read || named(&w.readers))) {
            // (the share lets it in already, and the files may not)
            let all: Vec<Change> = w.grant(d).into_iter().collect();
            return if all.is_empty() { Ok(()) } else { self.change(&all, &r.nfs).await.0 };
        }
        if write { &mut w.writers } else { &mut w.readers }.push(server.to_lowercase());
        // (what else could be put right there is not what was asked for)
        let all: Vec<Change> = changes(&r, d, &w)?.into_iter().filter(|c| off || matches!(c, Change::MakeNfs(_) | Change::SetNfs(_) | Change::DropNfs(_) | Change::Grant { .. })).collect();
        self.change(&all, &r.nfs).await.0
    }

    /// The users, the groups, and the access lists of these datasets.
    pub async fn rights(&self, paths: &[String]) -> Said<Rights> {
        self.open().await?.rights(paths).await
    }

    /// The datasets in which servers can't open all of the first folders, though their share lets
    /// them. What the dataset itself says of them is in `r` already.
    pub async fn closed(&self, r: &Rights) -> Said<Vec<String>> {
        let mut s = self.open().await?;
        let mut all = vec![];
        for one in &r.servers {
            let Some(who) = one.who().filter(|w| !matches!(w, Who::Servers(0, _))) else { continue };
            let fits = r.acls.get(&one.path).is_some_and(|a| a.problem().is_none());
            if fits && !all.contains(&one.path) && s.closed_inside(&one.path, who, one.need()).await? {
                all.push(one.path.clone());
            }
        }
        Ok(all)
    }

    pub async fn deed(&self, d: &Deed, paths: &[String]) -> (Said<()>, Option<Rights>) {
        let work = async {
            let mut s = self.open().await?;
            s.mend(d).await?;
            s.deed(d).await
        };
        let done = work.await;
        (done, self.rights(paths).await.ok())
    }

    /// Puts the key of this PC on the user that this signs in as, beside the ones that are there,
    /// and turns SSH on. Its settings and sudo stay as they are.
    pub async fn set_up_ssh(&self, key: &str) -> (Said<()>, Option<Reading>) {
        let work = async {
            let mut s = self.open().await?;
            let user = s.rows::<Row>("user.query", json!([[["username", "=", self.user]]])).await?.into_iter().next().ok_or("The TrueNAS does not know this user.")?;
            let old = user.sshpubkey.unwrap_or_default();
            if !has_key(&old, key) {
                let all = format!("{}\n{}", old.trim_end(), key.trim());
                s.call("user.update", json!([user.id, { "sshpubkey": all.trim() }])).await?;
            }
            s.run("ssh").await
        };
        (work.await, self.read().await.ok())
    }

    /// Makes the NFS shares of a folder what they were before a change that was interrupted.
    pub async fn put_back(&self, path: &str, before: &[Nfs]) -> (Said<()>, Option<Reading>) {
        let work = async { self.open().await?.undo(before, &[path]).await.map(|_| ()) };
        (work.await, self.read().await.ok())
    }

    /// Does the changes one after another and reads what there is then. Says why it stopped, if
    /// it did. `seen` are the shares that the changes were made for: others mean that somebody else
    /// changed them, and then nothing is done.
    pub async fn change(&self, all: &[Change], seen: &[Nfs]) -> (Said<()>, Option<Reading>) {
        let mut s = match self.open().await {
            Ok(s) => s,
            Err(e) => return (Err(e), None),
        };
        let mut done = Ok(());
        let shares = all.iter().any(|c| matches!(c, Change::DropNfs(_) | Change::SetNfs(_) | Change::MakeNfs(_)));
        let before = if shares { s.rows::<Nfs>("sharing.nfs.query", json!([])).await } else { Ok(vec![]) };
        let before = match before {
            Ok(b) => b,
            Err(e) => return (Err(e), None),
        };
        let folders = |all: &[Change]| -> Vec<String> { all.iter().filter_map(|c| match c { Change::MakeNfs(s) | Change::SetNfs(s) => Some(s.path.clone()), Change::DropNfs(id) => before.iter().chain(seen).find(|b| b.id == *id).map(|b| b.path.clone()), _ => None }).map(|p| p.trim_end_matches('/').to_string()).collect() };
        let ours = folders(all);
        let of = |all: &[Nfs]| {
            let mut all: Vec<Nfs> = all.iter().filter(|s| ours.iter().any(|p| p == s.path.trim_end_matches('/'))).cloned().collect();
            all.sort_by_key(|s| s.id);
            all
        };
        if of(&before) != of(seen) {
            return (Err("Somebody else changed its NFS shares in the meantime, so nothing was done. Look at them again, and then change them.".into()), s.read(&self.user).await.ok());
        }
        for (i, c) in all.iter().enumerate() {
            if let Err(e) = s.change(c).await {
                log::warn!("TrueNAS: {}: {e}", c.text().0);
                let mut why = format!("{}: {e}", c.text().0);
                let paths = folders(&all[..=i]);
                let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
                let mut undone = s.undo(&before, &paths).await;
                if undone.is_err() {
                    // (the connection may be what failed)
                    if let Ok(new) = self.open().await {
                        s = new;
                        undone = s.undo(&before, &paths).await;
                    }
                }
                match undone {
                    Ok(true) => why += " The NFS shares are as they were before.",
                    Ok(false) => {}
                    Err(e) => {
                        log::warn!("TrueNAS: NFS shares not put back: {e}");
                        why += " The NFS shares could not be put back as they were, so look at them in TrueNAS.";
                    }
                }
                if all[..i].iter().any(|c| matches!(c, Change::MakeSmb { .. } | Change::EnableSmb(_) | Change::Purpose(..) | Change::DropSmb(_))) {
                    why += " What was changed for SMB before that stays.";
                }
                done = Err(why);
                break;
            }
        }
        // (after a problem, too: some of it may be done)
        let now = match s.read(&self.user).await {
            Ok(r) => Some(r),
            Err(_) => self.read().await.ok(),
        };
        (done, now)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Row {
    id: Value,
    r#type: String,
    mountpoint: Option<String>,
    locked: Option<bool>,
    used: Value,
    usedbysnapshots: Value,
    available: Value,
    readonly: Value,
    service: String,
    state: String,
    username: String,
    group: Value,
    builtin: bool,
    error: Option<String>,
    sshpubkey: Option<String>,
    full_name: Option<String>,
    smb: bool,
    immutable: bool,
    roles: Vec<String>,
    groups: Vec<i64>,
    users: Vec<i64>,
    uid: i64,
    gid: i64,
    name: String,
}

/// A property of a dataset that is a number of bytes.
pub(super) fn number(v: &Value) -> u64 {
    v["parsed"].as_u64().or_else(|| v["rawvalue"].as_str()?.parse().ok()).unwrap_or(0)
}

impl Row {
    fn dataset(self) -> Dataset {
        Dataset {
            id: self.id.as_str().unwrap_or_default().into(),
            path: self.mountpoint.filter(|m| m.starts_with("/mnt/")).unwrap_or_default().trim_end_matches('/').into(),
            used: number(&self.used),
            older: number(&self.usedbysnapshots),
            locked: self.locked == Some(true),
            read_only: self.readonly["parsed"] == true || self.readonly["value"] == "ON",
        }
    }

    /// The name of a group.
    fn title(&self) -> &str {
        if self.name.is_empty() { self.group.as_str().unwrap_or_default() } else { &self.name }
    }

    fn is_called(&self, group: &str) -> bool {
        self.name == group || self.group == group
    }
}

impl Session {
    pub(super) async fn call(&mut self, method: &str, params: Value) -> Said<Value> {
        const LOST: &str = "The connection to the TrueNAS was lost.";
        self.last += 1;
        let ask = json!({ "jsonrpc": "2.0", "id": self.last, "method": method, "params": params }).to_string();
        self.open_call = true;
        let work = async {
            self.socket.send(Message::text(ask)).await.map_err(|_| LOST.to_string())?;
            loop {
                let text = match self.socket.next().await {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(LOST.to_string()),
                    Some(Ok(_)) => continue,
                };
                let mut v: Value = serde_json::from_str(&text).map_err(|_| "The TrueNAS sent an answer that Crawlspace does not understand.".to_string())?;
                // (it also tells about jobs and changes on its own)
                if v["id"].as_u64() != Some(self.last) {
                    continue;
                }
                self.open_call = false;
                if v.get("error").is_some_and(|e| !e.is_null()) {
                    log::info!("TrueNAS: {method}: {} {}", v["error"]["code"], v["error"]["data"]["errname"]);
                    return Err(reason(&v["error"]));
                }
                return Ok(v["result"].take());
            }
        };
        tokio::time::timeout(Duration::from_secs(60), work).await.map_err(|_| {
            log::warn!("TrueNAS: {method} took too long");
            "The TrueNAS did not answer in time. Look at Jobs on its web page, and try again when it is done.".to_string()
        })?
    }

    pub(super) async fn rows<T: DeserializeOwned>(&mut self, method: &str, params: Value) -> Said<Vec<T>> {
        let v = self.call(method, params).await?;
        serde_json::from_value(v).map_err(|e| {
            log::warn!("TrueNAS: {method}: {e}");
            "The TrueNAS sent an answer that Crawlspace does not understand.".into()
        })
    }

    async fn read(&mut self, user: &str) -> Said<Reading> {
        let info = self.call("system.info", json!([])).await?;
        let version = info["version"].as_str().unwrap_or_default().trim_start_matches("TrueNAS-").trim_start_matches("SCALE-").to_string();
        let rows = self.dataset_rows().await?;
        let mut space: Vec<Space> = rows.iter().filter(|r| r.id.as_str().is_some_and(|id| !id.contains('/') && id != "boot-pool")).map(|r| Space { name: r.id.as_str().unwrap_or_default().into(), used: number(&r.used), total: number(&r.used) + number(&r.available) }).filter(|s| s.total > 0).collect();
        space.sort_by(|a, b| a.name.cmp(&b.name));
        space.dedup_by(|a, b| a.name == b.name);
        let all: Vec<Dataset> = rows.into_iter().map(Row::dataset).collect();
        let older: Vec<(String, u64)> = all.iter().map(|d| (d.id.clone(), d.older)).collect();
        let mut pools: Vec<String> = all.iter().filter(|d| !d.id.contains('/') && d.id != "boot-pool" && !d.locked).map(|d| d.id.clone()).collect();
        pools.sort();
        pools.dedup();
        let mut datasets: Vec<Dataset> = all.into_iter().filter(Dataset::is_ours).collect();
        datasets.sort_by(|a, b| a.id.cmp(&b.id));
        datasets.dedup_by(|a, b| a.id == b.id);
        let tasks = self.rows::<Value>("replication.query", json!([])).await.unwrap_or_default();
        let tasks: Vec<_> = tasks.iter().filter_map(crate::core::copies::task).collect();
        let mut unfinished = vec![];
        for d in datasets.iter().filter(|d| crate::core::copies::is_inside(&d.id) && !d.read_only && !d.locked && !tasks.iter().any(|(id, _)| *id == d.id)) {
            if super::copies::is_unfinished(self, &d.id, &d.path).await {
                unfinished.push(d.id.clone());
            }
        }
        let mut copies = crate::core::copies::split(&mut datasets, tasks, &unfinished);
        for c in copies.iter_mut().filter(|c| !c.empty && !c.task.as_ref().is_some_and(|t| t.whole)) {
            c.empty = super::copies::has_none(self, &c.id).await;
        }
        let smb = self.rows::<Smb>("sharing.smb.query", json!([])).await?;
        let nfs = self.rows::<Nfs>("sharing.nfs.query", json!([])).await?;
        let on = self.rows::<Row>("service.query", json!([])).await?.into_iter().filter(|s| s.state == "RUNNING").map(|s| s.service).collect();
        // (only good to know, so a TrueNAS that does not tell is no problem)
        let text = |v: &Value| v.as_str().map(String::from);
        let mut guests = vec![];
        for g in self.rows::<Value>("nfs.get_nfs3_clients", json!([])).await.unwrap_or_default() {
            guests.extend(text(&g["ip"]).map(|ip| (ip, text(&g["export"]).map(|p| p.split_once(':').map_or(p.clone(), |(_, p)| p.into())))));
        }
        for g in self.rows::<Value>("nfs.get_nfs4_clients", json!([])).await.unwrap_or_default() {
            guests.extend(text(&g["info"]["address"]).and_then(|a| crate::core::nas::guest(&a)).map(|ip| (ip, None)));
        }
        guests.sort();
        guests.dedup();
        let users = self.rows::<Row>("user.query", json!([[["local", "=", true]]])).await?;
        let keys = users.iter().find(|u| u.username == user).and_then(|u| u.sshpubkey.clone()).unwrap_or_default();
        let mut people: Vec<Person> = users
            .into_iter()
            .filter(|u| !u.builtin || u.username == "root" || u.username == "apps")
            .filter_map(|u| Some(Person { id: u.id.as_i64()?, group: u.group["bsdgrp_group"].as_str().unwrap_or_default().into(), uid: u.uid, name: u.username }))
            .collect();
        people.sort_by_key(|p| p.name.to_lowercase());
        let alerts = self.rows::<Value>("alert.list", json!([])).await.unwrap_or_default();
        let status = self.rows::<Value>("pool.query", json!([])).await.unwrap_or_default();
        let disks = self.rows::<Value>("disk.query", json!([[], { "extra": { "pools": true } }])).await.unwrap_or_default();
        let mut health = health::read(&alerts, &status, &disks, info["uptime_seconds"].as_f64().unwrap_or(0.0) as u64);
        for p in &mut health.pools {
            p.older = older.iter().filter(|(id, _)| id.split('/').next() == Some(p.name.as_str())).map(|(_, n)| n).sum();
        }
        let plans = self.rows::<Value>("pool.snapshottask.query", json!([])).await.unwrap_or_default();
        let nights = plans.iter().filter_map(health::night).collect();
        let mut taken = std::collections::BTreeMap::new();
        for t in &plans {
            if let (Some(d), at @ 1..) = (t["dataset"].as_str(), health::date(&t["state"]["datetime"]) / 1000) {
                let last = taken.entry(d.to_string()).or_insert(at);
                *last = at.max(*last);
            }
        }
        Ok(Reading { version, datasets, copies, smb, nfs, on, people, pools, space, keys, guests, health, nights, taken })
    }

    /// All of them, also whole pools and those that TrueNAS made for itself.
    async fn datasets(&mut self) -> Said<Vec<Dataset>> {
        Ok(self.dataset_rows().await?.into_iter().map(Row::dataset).collect())
    }

    async fn dataset_rows(&mut self) -> Said<Vec<Row>> {
        self.rows::<Row>("pool.dataset.query", json!([[["type", "=", "FILESYSTEM"]], { "extra": { "flat": true, "retrieve_user_props": false } }])).await
    }

    /// Makes the NFS shares of these folders again what they were, so that no server loses its
    /// files when only half of the changes worked. Says whether there was something to do.
    async fn undo(&mut self, before: &[Nfs], paths: &[&str]) -> Said<bool> {
        if paths.is_empty() {
            return Ok(false);
        }
        let ours = |s: &&Nfs| paths.iter().any(|p| p.trim_end_matches('/') == s.path.trim_end_matches('/'));
        let now = self.rows::<Nfs>("sharing.nfs.query", json!([])).await?;
        let mut did = false;
        for s in now.iter().filter(ours).filter(|s| !before.iter().any(|b| b.id == s.id)) {
            self.call("sharing.nfs.delete", json!([s.id])).await?;
            did = true;
        }
        let there = |s: &Nfs| now.iter().find(|n| n.id == s.id);
        for s in before.iter().filter(ours).filter(|s| there(s).is_some_and(|n| n != *s)) {
            self.call("sharing.nfs.update", json!([s.id, form(s, false)])).await?;
            did = true;
        }
        for s in before.iter().filter(ours).filter(|s| there(s).is_none()) {
            let mut form = form(s, true);
            form["enabled"] = json!(s.enabled);
            self.call("sharing.nfs.create", json!([form])).await?;
            did = true;
        }
        Ok(did)
    }

    async fn change(&mut self, c: &Change) -> Said<()> {
        // (the kind of an SMB share is written down in its options once more)
        let kind = |p: &str| json!({ "purpose": p, "options": { "purpose": p } });
        match c {
            Change::MakeSmb { name, path, purpose } => {
                let mut form = kind(purpose);
                form["name"] = json!(name);
                form["path"] = json!(path);
                self.call("sharing.smb.create", json!([form])).await
            }
            Change::EnableSmb(id) => self.call("sharing.smb.update", json!([id, { "enabled": true }])).await,
            Change::Purpose(id, p) => self.call("sharing.smb.update", json!([id, kind(p)])).await,
            Change::DropSmb(id) => self.call("sharing.smb.delete", json!([id])).await,
            Change::MakeNfs(s) => self.call("sharing.nfs.create", json!([form(s, true)])).await,
            Change::SetNfs(s) => self.call("sharing.nfs.update", json!([s.id, form(s, false)])).await,
            Change::DropNfs(id) => self.call("sharing.nfs.delete", json!([id])).await,
            Change::Run(service) => return self.run(service).await,
            Change::MakeUser(number) => return self.make_servers(*number).await,
            Change::Grant { path, user, group, write } => return self.grant(path, user, group, *write, false).await,
            Change::GrantAll { path, user, group, write } => return self.grant(path, user, group, *write, true).await,
            Change::Rights { path, new } => return self.open_to(path, &new.iter().map(|(w, _, l)| (*w, *l)).collect::<Vec<_>>()).await,
        }
        .map(|_| ())
    }

    /// The user for the servers and its group, both with this number, or else the next free one.
    async fn make_servers(&mut self, number: i64) -> Said<()> {
        let users = self.rows::<Row>("user.query", json!([])).await?;
        let groups = self.rows::<Row>("group.query", json!([])).await?;
        if users.iter().any(|u| u.username == SERVERS) {
            return Ok(());
        }
        let mut n = number;
        let group = match groups.iter().find(|g| g.name == SERVERS || g.group == SERVERS) {
            // (a problem came between the two calls last time)
            Some(g) => {
                n = g.gid;
                g.id.clone()
            }
            None => {
                while users.iter().any(|u| u.uid == n) || groups.iter().any(|g| g.gid == n) {
                    n += 1;
                }
                self.call("group.create", json!([{ "name": SERVERS, "gid": n, "smb": false }])).await?
            }
        };
        while users.iter().any(|u| u.uid == n) {
            n += 1;
        }
        self.call("user.create", json!([{ "username": SERVERS, "full_name": "Servers by NFS (Crawlspace)", "uid": n, "group": group, "password_disabled": true, "smb": false, "shell": "/usr/sbin/nologin" }])).await.map(|_| ())
    }

    /// Lets this user with this one group use the files, those that are there now too. Nothing
    /// is changed if they can already, unless each file may have rights of its own (`all`).
    async fn grant(&mut self, path: &str, user: &str, group: &str, write: bool, all: bool) -> Said<()> {
        let mut r = Rights { acls: [(path.to_string(), Acl::default())].into(), ..Default::default() };
        let share = Nfs { path: path.into(), ro: !write, enabled: true, mapall_user: Some(user.into()), mapall_group: Some(group.into()), ..Default::default() };
        self.servers(&mut r, vec![share]).await?;
        let Some(s) = r.servers.first() else { return Ok(()) };
        // (root may do everything)
        let Some(who) = s.who().filter(|w| !matches!(w, Who::Servers(0, _))) else { return Ok(()) };
        let need = s.need();
        if all {
            let id = path.strip_prefix("/mnt/").unwrap_or_default();
            let mut acl = self.any_acl(path).await?;
            if let Some(why) = acl.problem().filter(|_| !acl.is_off()) {
                return Err(why.into());
            }
            self.snapshot(id, "before-take-over").await?;
            if acl.is_off() {
                acl = self.turn_on(id, path).await?;
            }
            let new = [(who, need.max(acl.level(who)))];
            return self.set_acl(path, &acl, &new, true).await;
        }
        let acl = self.acl(path).await?;
        if acl.level(who) >= need && !self.closed_inside(path, who, need).await? {
            return Ok(());
        }
        self.snapshot(path.strip_prefix("/mnt/").unwrap_or_default(), "before-permissions").await?;
        self.set_acl(path, &acl, &[(who, s.need())], true).await
    }

    /// Whether one of the folders in a dataset lets them do less than its top does, such as in a
    /// pool from another TrueNAS. The first ones tell; there can be very many.
    async fn closed_inside(&mut self, path: &str, who: Who, need: Level) -> Said<bool> {
        let datasets: Vec<String> = self.datasets().await?.into_iter().map(|d| d.path).collect();
        let all = self.rows::<Value>("filesystem.listdir", json!([path, [["type", "=", "DIRECTORY"]], { "select": ["path", "type"], "limit": 100 }])).await?;
        for at in all.iter().filter_map(|e| e["path"].as_str()).filter(|p| !datasets.iter().any(|d| d == p) && !p.ends_with("/.zfs")) {
            let acl = self.any_acl(at).await?;
            if !acl.is_off() && acl.level(who) < need {
                log::info!("a folder in {path} is closed to the servers");
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Also one that is off.
    async fn any_acl(&mut self, path: &str) -> Said<Acl> {
        let v = self.call("filesystem.getacl", json!([path, true, false])).await?;
        serde_json::from_value(v).map_err(|_| "The TrueNAS sent an access list that Crawlspace does not understand.".into())
    }

    async fn snapshot(&mut self, id: &str, what: &str) -> Said<()> {
        let name = format!("crawlspace-{what}-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
        let form = json!([{ "dataset": id, "name": name }]);
        // (25.04 still has the older name for it)
        let made = match self.call("pool.snapshot.create", form.clone()).await {
            Err(why) => self.call("zfs.snapshot.create", form).await.map_err(|_| why),
            ok => ok,
        };
        made.map(|_| ()).map_err(|why| format!("There is no snapshot, so nothing was changed. {why}"))
    }

    /// Gives a dataset an access list where it has none.
    async fn turn_on(&mut self, id: &str, path: &str) -> Said<Acl> {
        self.call("pool.dataset.update", json!([id, { "acltype": "NFSV4", "aclmode": "PASSTHROUGH" }])).await?;
        let acl = self.any_acl(path).await?;
        if acl.is_off() {
            return Err("The TrueNAS did not turn its access list on.".into());
        }
        Ok(acl)
    }

    async fn acl(&mut self, path: &str) -> Said<Acl> {
        let acl = self.any_acl(path).await?;
        acl.problem().map_or(Ok(acl), |p| Err(p.into()))
    }

    /// Refuses to start while the TrueNAS still works on an access list, also from before the app
    /// was started again.
    async fn no_other_work(&mut self) -> Said<()> {
        let all = self.rows::<Value>("core.get_jobs", json!([[["method", "=", "filesystem.setacl"], ["state", "in", ["RUNNING", "WAITING"]]]])).await.unwrap_or_default();
        if all.iter().any(|j| j["method"] == "filesystem.setacl" && (j["state"] == "RUNNING" || j["state"] == "WAITING")) {
            return Err("The TrueNAS is still changing the permissions of files from before. Try again when it is done. Jobs on its web page shows how far it is.".into());
        }
        Ok(())
    }

    /// The access lists of the datasets inside of this one, other than these.
    async fn inside(&mut self, path: &str, but: &[String]) -> Said<Vec<Acl>> {
        let mut all = vec![];
        for d in self.datasets().await?.into_iter().filter(|d| !d.locked && !d.read_only && d.path.starts_with(&format!("{path}/")) && !but.contains(&d.path)) {
            all.push(self.any_acl(&d.path).await?);
        }
        Ok(all)
    }

    /// With `all`, also for each file in it: take a snapshot before that.
    async fn set_acl(&mut self, path: &str, now: &Acl, new: &[(Who, Level)], all: bool) -> Said<()> {
        self.no_other_work().await?;
        // (datasets inside it keep theirs, and whoever may use one of those still gets there)
        let list = Acl { acl: Some(now.with(new)), ..now.clone() }.passing(&self.inside(path, &[]).await?);
        let mut form = json!({ "path": path, "dacl": list, "options": { "recursive": all, "traverse": false } });
        if new.iter().all(|(w, _)| matches!(w, Who::Servers(..))) {
            // (by NFS, they need no way through the folders above it, which TrueNAS asks for)
            form["options"]["validate_effective_acl"] = json!(false);
        }
        let job = self.call("filesystem.setacl", json!([form])).await?;
        // (a lot of files take a while)
        self.wait(job, LONG).await
    }

    /// Runs the TrueNAS itself, so it is changed there.
    fn is_admin(&self, u: &Row) -> bool {
        u.immutable || !u.roles.is_empty() || u.username == self.user
    }

    /// The users and the groups that somebody made.
    async fn accounts(&mut self) -> Said<(Vec<Row>, Vec<Row>)> {
        let ours = json!([[["local", "=", true], ["builtin", "=", false]]]);
        Ok((self.rows("user.query", ours.clone()).await?, self.rows("group.query", ours).await?))
    }

    /// The id of this group, which is made if it is not there.
    async fn group(&mut self, g: &Join, smb: bool, groups: &mut Vec<Row>) -> Said<i64> {
        if let Some(there) = groups.iter().find(|x| x.is_called(&g.name)) {
            return there.id.as_i64().ok_or_else(|| "The TrueNAS sent a group that Crawlspace does not understand.".into());
        }
        // (users have numbers of their own, so one of them may have the same)
        if let Some(whose) = self.rows::<Row>("group.query", json!([[["gid", "=", g.gid]]])).await?.into_iter().find(|x| x.gid == g.gid) {
            return Err(format!("The number {} of the group {} belongs to the group {} there. Open {} and press Give a New Number.", g.gid, g.name, whose.title(), g.name));
        }
        let made = self.call("group.create", json!([{ "name": g.name, "gid": g.gid, "smb": smb }])).await?;
        groups.push(Row { id: made.clone(), gid: g.gid, name: g.name.clone(), ..Default::default() });
        made.as_i64().ok_or_else(|| "The TrueNAS did not say what the new group is.".into())
    }

    async fn rights(&mut self, paths: &[String]) -> Said<Rights> {
        let (users, all_groups) = self.accounts().await?;
        let mut numbers: Vec<i64> = users.iter().map(|u| u.uid).chain(all_groups.iter().map(|g| g.gid)).collect();
        // (each user has a group of its own with the same name)
        let own: Vec<(i64, String)> = users.iter().filter_map(|u| Some((u.group["id"].as_i64()?, u.username.clone()))).collect();
        let mut members: Vec<Member> = users
            .into_iter()
            .filter_map(|u| Some(Member { id: u.id.as_i64()?, uid: u.uid, gid: all_groups.iter().find(|g| g.id.is_i64() && g.id == u.group["id"]).map_or(0, |g| g.gid), admin: self.is_admin(&u), full_name: u.full_name.unwrap_or_default(), smb: u.smb, groups: u.groups, name: u.username }))
            .collect();
        // (servers are not people)
        members.retain(|m| m.name != SERVERS);
        members.sort_by_key(|m| m.name.to_lowercase());
        let mut groups: Vec<Group> = all_groups
            .into_iter()
            .filter_map(|g| Some(Group { admin: !g.roles.is_empty(), id: g.id.as_i64()?, gid: g.gid, name: if g.name.is_empty() { g.group.as_str()?.into() } else { g.name } }))
            .filter(|g| !own.iter().any(|(id, name)| *id == g.id && *name == g.name))
            .collect();
        groups.sort_by_key(|g| g.name.to_lowercase());
        let mut acls = std::collections::BTreeMap::new();
        for p in paths {
            let v = self.call("filesystem.getacl", json!([p, true, false])).await;
            let acl = v.ok().and_then(|v| serde_json::from_value::<Acl>(v).ok()).unwrap_or_default();
            numbers.extend(acl.uid.into_iter().chain(acl.gid).chain(acl.acl.iter().flatten().filter_map(|e| e["id"].as_i64())));
            acls.insert(p.clone(), acl);
        }
        let every = json!([[["local", "=", true]]]);
        let known = match (self.rows::<Row>("user.query", every.clone()).await, self.rows::<Row>("group.query", every).await) {
            (Ok(u), Ok(g)) => Some((u.iter().map(|u| u.uid).chain([0]).collect(), g.iter().map(|g| g.gid).chain([0, crate::core::rights::SMB_USERS]).collect())),
            _ => None,
        };
        let mut r = Rights { members, groups, acls, servers: vec![], numbers, known };
        let shares: Vec<Nfs> = self.rows::<Nfs>("sharing.nfs.query", json!([])).await?.into_iter().filter(|s| s.enabled).collect();
        self.servers(&mut r, shares).await?;
        Ok(r)
    }

    /// Adds whom the servers are in these shares.
    async fn servers(&mut self, r: &mut Rights, shares: Vec<Nfs>) -> Said<()> {
        let named = |n: &Option<String>| n.clone().filter(|n| !n.is_empty());
        let (users, groups): (Vec<_>, Vec<_>) = shares.iter().map(|s| (named(&s.mapall_user), named(&s.mapall_group))).unzip();
        let (users, groups): (Vec<String>, Vec<String>) = (users.into_iter().flatten().collect(), groups.into_iter().flatten().collect());
        // (also those that TrueNAS made, which are left out above)
        let users = if users.is_empty() { vec![] } else { self.rows::<Row>("user.query", json!([[["username", "in", users]]])).await? };
        let groups = if groups.is_empty() { vec![] } else { self.rows::<Row>("group.query", json!([[["group", "in", groups]]])).await? };
        // (a share for a user but no group acts as nobody's group)
        const NOBODY: i64 = 65534;
        for s in shares {
            let user = named(&s.mapall_user).and_then(|n| {
                let uid = users.iter().find(|u| u.username == n)?.uid;
                let gid = match named(&s.mapall_group) {
                    Some(g) => groups.iter().find(|x| x.group == g.as_str() || x.name == g)?.gid,
                    None => NOBODY,
                };
                Some((n, uid, gid))
            });
            r.add_servers(&s.path, user, !s.ro);
        }
        Ok(())
    }

    /// Whom the servers are in a dataset, and what their shares let them do. (Root may do
    /// everything.)
    async fn needs(&mut self, path: &str) -> Said<Vec<(Who, Level)>> {
        let mut r = Rights { acls: [(path.to_string(), Acl::default())].into(), ..Default::default() };
        let shares = self.rows::<Nfs>("sharing.nfs.query", json!([])).await?.into_iter().filter(|s| s.enabled).collect();
        self.servers(&mut r, shares).await?;
        Ok(r.servers.iter().filter_map(|s| Some((s.who().filter(|w| !matches!(w, Who::Servers(0, _)))?, s.need()))).collect())
    }

    /// Other levels for some, on top of what there is now, so that a change made in TrueNAS
    /// meanwhile stays.
    async fn open_to(&mut self, path: &str, new: &[(Who, Level)]) -> Said<()> {
        let acl = self.acl(path).await?;
        let mut all = new.to_vec();
        all.extend(self.needs(path).await?.into_iter().map(|(w, need)| (w, need.max(acl.level(w)))));
        self.no_other_work().await?;
        self.snapshot(path.strip_prefix("/mnt/").unwrap_or_default(), "before-permissions").await?;
        self.set_acl(path, &acl, &all, true).await
    }

    async fn deed(&mut self, d: &Deed) -> Said<()> {
        match d {
            Deed::Rights(path, new) => return self.open_to(path, new).await,
            Deed::Several(all) => {
                let mut problems = vec![];
                for d in all {
                    Box::pin(self.mend(d)).await?;
                    match (Box::pin(self.deed(d)).await, d) {
                        (Ok(()), _) => {}
                        (Err(why), Deed::Rights(path, _)) => problems.push((path.trim_start_matches("/mnt/").to_string(), why)),
                        (Err(why), Deed::Reset(paths, _)) => {
                            // (it names the dataset itself)
                            let name = paths.iter().map(|p| p.trim_start_matches("/mnt/")).collect::<Vec<_>>().join(", ");
                            let why = why.strip_prefix(&format!("{name}: ")).map(String::from).unwrap_or(why);
                            problems.push((name, why));
                        }
                        (Err(why), _) => return Err(why),
                    }
                }
                return if problems.is_empty() { Ok(()) } else { Err(by_reason(problems)) };
            }
            Deed::Person { name, full_name, uid, smb, password, join, leave } => {
                let (users, mut groups) = self.accounts().await?;
                let mut joined = vec![];
                for g in join {
                    joined.push(self.group(g, true, &mut groups).await?);
                }
                let Some(now) = users.into_iter().find(|u| u.username == *name) else {
                    if *smb && password.is_empty() {
                        return Err(format!("{name} is not there yet. Type the password, and it is made there too."));
                    }
                    if groups.iter().any(|g| g.is_called(name)) {
                        return Err(format!("There is a group called {name}, so there can't be a person with this name."));
                    }
                    if let Some(whose) = self.rows::<Row>("user.query", json!([[["uid", "=", uid]]])).await?.into_iter().find(|u| u.uid == *uid) {
                        return Err(format!("The number {uid} of {name} belongs to the user {} there. Open {name} and press Give a New Number.", whose.username));
                    }
                    // Its own group gets the same number if no group has that. Another one does as
                    // well, as files belong to the user.
                    let all = self.rows::<Row>("group.query", json!([])).await?;
                    let gid = std::iter::once(*uid).chain(crate::core::accounts::FIRST..).find(|n| !all.iter().any(|g| g.gid == *n)).unwrap_or(*uid);
                    let own = self.group(&Join { name: name.clone(), gid }, false, &mut groups).await?;
                    let mut form = json!({ "username": name, "full_name": if full_name.is_empty() { name } else { full_name }, "uid": uid, "group": own, "groups": joined, "smb": smb, "shell": "/usr/sbin/nologin" });
                    if *smb {
                        form["password"] = json!(password);
                    } else {
                        form["password_disabled"] = json!(true);
                    }
                    if let Err(why) = self.call("user.create", json!([form])).await {
                        let _ = self.call("group.delete", json!([own, { "delete_users": false }])).await;
                        return Err(why);
                    }
                    return Ok(());
                };
                // (it takes the whole list, so that is made from what there is now)
                let left: Vec<i64> = groups.iter().filter(|g| leave.iter().any(|l| g.is_called(l))).filter_map(|g| g.id.as_i64()).collect();
                let mut wanted: Vec<i64> = now.groups.iter().filter(|g| !left.contains(g)).copied().collect();
                wanted.extend(joined.iter().filter(|g| !now.groups.contains(g)));
                let mut form = json!({});
                if wanted != now.groups {
                    form["groups"] = json!(wanted);
                }
                if !password.is_empty() && !self.is_admin(&now) {
                    form["password"] = json!(password);
                }
                if form == json!({}) {
                    return Ok(());
                }
                self.call("user.update", json!([now.id, form])).await?
            }
            Deed::DropPerson(name) => {
                let Some(now) = self.accounts().await?.0.into_iter().find(|u| u.username == *name) else { return Ok(()) };
                if self.is_admin(&now) || name == SERVERS {
                    return Err(format!("{name} runs this TrueNAS, so it is not deleted from here."));
                }
                self.no_server_is(name).await?;
                if self.is_left(name, true).await? {
                    return Ok(());
                }
                self.call("user.delete", json!([now.id, { "delete_group": true }])).await?
            }
            Deed::Team { group, join, leave } => {
                let (users, mut groups) = self.accounts().await?;
                if users.iter().any(|u| u.username == group.name) {
                    return Err(format!("There is a person called {}, so there can't be a group with this name.", group.name));
                }
                let id = self.group(group, true, &mut groups).await?;
                let now = groups.iter().find(|g| g.id.as_i64() == Some(id)).map(|g| g.users.clone()).unwrap_or_default();
                let ids = |names: &[String]| users.iter().filter(|u| names.contains(&u.username)).filter_map(|u| u.id.as_i64()).collect::<Vec<_>>();
                let (join, leave) = (ids(join), ids(leave));
                let mut wanted: Vec<i64> = now.iter().filter(|u| !leave.contains(u)).copied().collect();
                wanted.extend(join.iter().filter(|u| !now.contains(u)));
                if wanted == now {
                    return Ok(());
                }
                self.call("group.update", json!([id, { "users": wanted }])).await?
            }
            Deed::DropTeam(name) => {
                let (users, groups) = self.accounts().await?;
                let Some(now) = groups.into_iter().find(|g| g.is_called(name)) else { return Ok(()) };
                if !now.roles.is_empty() || users.iter().any(|u| u.username == *name) {
                    return Err(format!("{name} is needed by this TrueNAS, so it is not deleted from here."));
                }
                self.no_server_is(name).await?;
                if self.is_left(name, false).await? {
                    return Ok(());
                }
                self.call("group.delete", json!([now.id, { "delete_users": false }])).await?
            }
            Deed::Renumber(new) => return Box::pin(self.renumber(new)).await,
            Deed::Reset(paths, new) => {
                let mut problems = vec![];
                for path in paths {
                    if let Err(why) = self.reset(path, new, paths).await {
                        problems.push(format!("{}: {why}", path.trim_start_matches("/mnt/")));
                    }
                }
                return if problems.is_empty() { Ok(()) } else { Err(problems.join(" ")) };
            }
        };
        Ok(())
    }

    /// TrueNAS leaves a share out when it does not know whom its servers are, so all of them would
    /// lose their files.
    async fn no_server_is(&mut self, name: &str) -> Said<()> {
        let all = self.rows::<Value>("sharing.nfs.query", json!([])).await?;
        if all.iter().any(|s| ["mapall_user", "mapall_group", "maproot_user", "maproot_group"].iter().any(|k| s[*k] == name)) {
            return Err(format!("Servers use the files as {name} by NFS. On the page of the dataset, under Options beside Servers (NFS), pick Automatic (servers) for Files Belong To first."));
        }
        Ok(())
    }

    /// Where these numbers have permissions. An error when some can't be seen or changed: then
    /// nothing may be taken from them yet.
    async fn named(&mut self, whom: &[Who], name: &str) -> Said<Vec<String>> {
        // (a copy gets its permissions from where it comes)
        let all: Vec<Dataset> = self.datasets().await?.into_iter().filter(|d| !d.read_only).filter(|d| d.is_ours() || !d.id.contains('/') && d.id != "boot-pool").collect();
        let locked: Vec<&str> = all.iter().filter(|d| d.locked).map(|d| d.id.as_str()).collect();
        if !locked.is_empty() {
            return Err(format!("{} is locked, and {name} may have permissions there. Unlock it on the web page of the TrueNAS first.", locked.join(" and ")));
        }
        let mut places = vec![];
        for d in all.iter().filter(|d| !d.path.is_empty()) {
            let is = |a: &Acl| !a.is_off() && whom.iter().any(|w| a.level(*w) != Level::None);
            if is(&self.any_acl(&d.path).await?) {
                places.push(d.path.clone());
                continue;
            }
            // (deeper ones are not looked at)
            let folders = self.rows::<Value>("filesystem.listdir", json!([d.path, [["type", "=", "DIRECTORY"]], { "limit": 200 }])).await.unwrap_or_default();
            for f in folders.iter().filter_map(|f| f["path"].as_str()).filter(|f| !all.iter().any(|d| d.path == *f)) {
                if self.any_acl(f).await.is_ok_and(|a| is(&a)) {
                    return Err(format!("The folder {} has permissions of its own for {name}, which would be lost. Change them on the web page of the TrueNAS first.", f.trim_start_matches("/mnt/")));
                }
            }
        }
        Ok(places)
    }

    /// Goes on where giving a new number stopped the last time: when only the one with the old
    /// number is there, it gets its name back.
    async fn mend(&mut self, d: &Deed) -> Said<()> {
        let (name, person) = match d {
            Deed::Person { name, .. } => (name, true),
            Deed::Team { group, .. } => (&group.name, false),
            Deed::Renumber(d) => return Box::pin(self.mend(d)).await,
            _ => return Ok(()),
        };
        let (users, groups) = self.accounts().await?;
        let old = old_name(name);
        let (user, group) = (users.iter().find(|u| u.username == old), groups.iter().find(|g| g.is_called(&old)));
        if if person { user.is_none() || users.iter().any(|u| u.username == *name) } else { group.is_none() || groups.iter().any(|g| g.is_called(name)) } {
            return Ok(());
        }
        if let Some(g) = group {
            // (the new one of a person that was not made any more)
            if let Some(empty) = groups.iter().find(|g| g.is_called(name)) {
                self.call("group.delete", json!([empty.id, { "delete_users": false }])).await?;
            }
            self.call("group.update", json!([g.id, { "name": name }])).await?;
        }
        if let Some(u) = user {
            self.call("user.update", json!([u.id, { "username": name }])).await?;
        }
        Ok(())
    }

    /// Whether this is what giving a new number left behind. Then its permissions go to the new one
    /// before it is deleted here.
    async fn is_left(&mut self, name: &str, person: bool) -> Said<bool> {
        if !name.ends_with("-old") {
            return Ok(false);
        }
        let (users, groups) = self.accounts().await?;
        let new = if person { users.iter().map(|u| u.username.clone()).find(|n| old_name(n) == name && n != name) } else { groups.iter().map(|g| g.title().to_string()).find(|n| old_name(n) == name && n != name) };
        if let Some(new) = new {
            self.finish(&new, person).await?;
            return Ok(true);
        }
        let number = if person { users.iter().find(|u| u.username == name).map(|u| Who::Person(u.uid)) } else { groups.iter().find(|g| g.is_called(name)).map(|g| Who::Group(g.gid)) };
        let places = self.named(&number.into_iter().collect::<Vec<_>>(), name).await?;
        match places.first() {
            Some(p) => Err(format!("{name} still has permissions in {}. If a new number for {} was not finished, open that and press Save first.", p.trim_start_matches("/mnt/"), name.trim_end_matches("-old"))),
            None => Ok(false),
        }
    }

    /// The new one gets what the old one may do, dataset by dataset. The old one is deleted when
    /// that worked everywhere, and else keeps the rest.
    async fn finish(&mut self, name: &str, person: bool) -> Said<()> {
        let (users, groups) = self.accounts().await?;
        let old = old_name(name);
        let mut pairs = vec![];
        let (user, was) = (users.iter().find(|u| person && u.username == *name), users.iter().find(|u| person && u.username == old));
        if let (Some(new), Some(was)) = (user, was) {
            pairs.push((Who::Person(was.uid), Who::Person(new.uid)));
        }
        let (group, had) = (groups.iter().find(|g| g.is_called(name)), groups.iter().find(|g| g.is_called(&old)));
        if let (Some(new), Some(had)) = (group, had) {
            pairs.push((Who::Group(had.gid), Who::Group(new.gid)));
        }
        if pairs.is_empty() {
            return Err(format!("{name} is not there with a new number."));
        }
        let whom: Vec<Who> = pairs.iter().map(|p| p.0).collect();
        let mut problems = vec![];
        for path in self.named(&whom, &old).await? {
            let work = async {
                let acl = self.any_acl(&path).await?;
                let mut new = vec![];
                for (old, now) in &pairs {
                    let level = acl.level(*old);
                    if level == Level::None || acl.is_owner(*old) && acl.level(*now) >= level {
                        continue;
                    }
                    new.push((*now, level.max(acl.level(*now))));
                    // (the owner stays the owner, which only a reset changes)
                    if !acl.is_owner(*old) {
                        new.push((*old, Level::None));
                    }
                }
                if new.is_empty() {
                    return Ok(());
                }
                self.no_other_work().await?;
                self.snapshot(path.strip_prefix("/mnt/").unwrap_or_default(), "before-permissions").await?;
                self.set_acl(&path, &acl, &new, true).await
            };
            let done: Said<()> = work.await;
            if let Err(why) = done {
                problems.push(format!("{}: {why}", path.trim_start_matches("/mnt/")));
            }
        }
        if !problems.is_empty() {
            return Err(format!("{name} has the new number, but not all permissions yet. {} So {old} stays, with the old number. Delete it on this page later: then the rest goes to {name} first.", problems.join(" ")));
        }
        if let Some(u) = was {
            self.call("user.delete", json!([u.id, { "delete_group": true }])).await?;
        } else if let Some(g) = had {
            self.call("group.delete", json!([g.id, { "delete_users": false }])).await?;
        }
        Ok(())
    }

    /// TrueNAS never changes a number, so there is a new one by the same name, and the old one goes
    /// once that works.
    async fn renumber(&mut self, new: &Deed) -> Said<()> {
        let (name, number, person) = match new {
            Deed::Person { name, uid, .. } => (name, *uid, true),
            Deed::Team { group, .. } => (&group.name, group.gid, false),
            _ => return Err("This has no number.".into()),
        };
        let (users, groups) = self.accounts().await?;
        let old = old_name(name);
        if if person { users.iter().any(|u| u.username == old) } else { groups.iter().any(|g| g.is_called(&old)) } {
            // (it was not finished the last time)
            self.finish(name, person).await?;
            return Box::pin(self.renumber(new)).await;
        }
        let user = users.iter().find(|u| person && u.username == *name);
        let group = groups.iter().find(|g| g.is_called(name));
        if user.map_or(group.is_none() || person, |u| u.uid == number) || (!person && group.is_some_and(|g| g.gid == number)) {
            return self.deed(new).await;
        }
        if name == SERVERS || user.is_some_and(|u| self.is_admin(u)) || group.is_some_and(|g| !g.roles.is_empty()) {
            return Err(format!("{name} is needed by this TrueNAS, so it keeps its number."));
        }
        self.no_server_is(name).await?;
        self.no_other_work().await?;
        // (before anything is changed: whether all of it can be)
        let whom: Vec<Who> = user.map(|u| Who::Person(u.uid)).into_iter().chain(group.map(|g| Who::Group(g.gid))).collect();
        self.named(&whom, name).await?;
        let mut new = new.clone();
        if let (Deed::Person { smb, password, join, leave, .. }, Some(u)) = (&mut new, user) {
            if *smb && password.is_empty() {
                return Err("Type a password first. TrueNAS can't take the old one along.".into());
            }
            for g in groups.iter().filter(|g| g.id.as_i64().is_some_and(|id| u.groups.contains(&id)) && !g.is_called(name)) {
                let n = g.title().to_string();
                if !leave.contains(&n) && !join.iter().any(|j| j.name == n) {
                    join.push(Join { name: n, gid: g.gid });
                }
            }
        }
        // (a name can be there only once)
        if let Some(u) = user {
            self.call("user.update", json!([u.id, { "username": old_name(name) }])).await?;
        }
        let made = async {
            if let Some(g) = group {
                self.call("group.update", json!([g.id, { "name": old_name(name) }])).await?;
            }
            self.deed(&new).await?;
            if person {
                return Ok(());
            }
            // (admins in it, too)
            let before = group.map(|g| g.users.clone()).unwrap_or_default();
            let Deed::Team { leave, .. } = &new else { return Ok(()) };
            let left: Vec<i64> = users.iter().filter(|u| leave.contains(&u.username)).filter_map(|u| u.id.as_i64()).collect();
            let now = self.accounts().await?.1.into_iter().find(|g| g.is_called(name)).ok_or("The new group is not there.")?;
            let mut all = now.users.clone();
            all.extend(before.iter().filter(|u| !left.contains(u) && !now.users.contains(u)));
            if all != now.users {
                self.call("group.update", json!([now.id, { "users": all }])).await?;
            }
            Ok(())
        };
        let made: Said<()> = made.await;
        if let Err(why) = made {
            let (now, there) = self.accounts().await?;
            if let Some(u) = now.iter().find(|u| person && u.username == *name && u.uid == number) {
                let _ = self.call("user.delete", json!([u.id, { "delete_group": true }])).await;
            }
            if let Some(g) = there.iter().find(|g| g.is_called(name) && g.gid == number) {
                let _ = self.call("group.delete", json!([g.id, { "delete_users": false }])).await;
            }
            if let Some(g) = group {
                self.call("group.update", json!([g.id, { "name": name }])).await?;
            }
            if let Some(u) = user {
                self.call("user.update", json!([u.id, { "username": name }])).await?;
            }
            return Err(format!("{why} {name} keeps the old number."));
        }
        self.finish(name, person).await
    }

    /// Gives a dataset a new list and root as its owner, with all that is in it but other datasets.
    async fn reset(&mut self, path: &str, new: &[(Who, Level)], picked: &[String]) -> Said<()> {
        let id = path.strip_prefix("/mnt/").filter(|id| Dataset { id: id.to_string(), ..Default::default() }.is_ours()).ok_or("Only datasets can be reset, not a whole pool or what TrueNAS keeps for itself.")?;
        let mut acl = self.any_acl(path).await?;
        let needs = self.needs(path).await?;
        self.no_other_work().await?;
        let inside = self.inside(path, picked).await?;
        self.snapshot(id, "before-reset").await?;
        if acl.is_off() {
            acl = self.turn_on(id, path).await?;
        }
        let mut all: Vec<(Who, Level)> = new.to_vec();
        for (who, need) in needs {
            match all.iter_mut().find(|(w, _)| *w == who) {
                Some(a) => a.1 = a.1.max(need),
                None => all.push((who, need)),
            }
        }
        let people = all.iter().any(|(w, l)| !matches!(w, Who::Servers(..)) && *l != Level::None);
        let list = Acl { acl: Some(acl.fresh(&all)), uid: Some(0), gid: Some(0), ..acl.clone() }.passing(&inside);
        let form = json!({ "path": path, "dacl": list, "uid": 0, "gid": 0, "options": { "recursive": true, "traverse": false, "validate_effective_acl": people } });
        let job = self.call("filesystem.setacl", json!([form])).await?;
        self.wait(job, LONG).await
    }

    /// Starts a service, now and at each start.
    pub(super) async fn run(&mut self, service: &str) -> Said<()> {
        self.call("service.update", json!([service, { "enable": true }])).await?;
        let job = self.call("service.control", json!(["START", service, { "silent": false }])).await?;
        self.wait(job, Duration::from_secs(120)).await
    }

    pub(super) async fn wait(&mut self, job: Value, limit: Duration) -> Said<()> {
        let start = std::time::Instant::now();
        while start.elapsed() < limit {
            let row = self.rows::<Row>("core.get_jobs", json!([[["id", "=", job]]])).await?.into_iter().next();
            match row.as_ref().map(|r| r.state.as_str()) {
                Some("SUCCESS") => return Ok(()),
                Some("FAILED" | "ABORTED") => return Err(row.and_then(|r| r.error).map(|e| plain(&e)).unwrap_or_else(|| "The TrueNAS could not do it. Jobs on its web page says why.".into())),
                // (often at first)
                _ => tokio::time::sleep(Duration::from_millis(if start.elapsed().as_secs() < 20 { 500 } else { 4000 })).await,
            }
        }
        Err("The TrueNAS is still working on it. Jobs on its web page shows how far it is.".into())
    }
}

/// A line for each reason, with the datasets that it is about: many often have the same one.
fn by_reason(all: Vec<(String, String)>) -> String {
    let mut lines: Vec<(String, Vec<String>)> = vec![];
    for (name, why) in all {
        match lines.iter_mut().find(|l| l.0 == why) {
            Some(l) => l.1.push(name),
            None => lines.push((why, vec![name])),
        }
    }
    lines.into_iter().map(|(why, names)| format!("{}: {why}", names.join(", "))).collect::<Vec<_>>().join("\n")
}

/// What an NFS share is made of. The path of one that is there stays.
fn form(s: &Nfs, new: bool) -> Value {
    let name = |n: &Option<String>| n.clone().filter(|n| !n.is_empty());
    let mut v = json!({ "ro": s.ro, "networks": s.networks, "hosts": s.hosts, "mapall_user": name(&s.mapall_user), "mapall_group": name(&s.mapall_group), "maproot_user": name(&s.maproot_user), "comment": s.comment });
    if s.maproot_user.is_none() {
        v["maproot_group"] = Value::Null;
    }
    if new {
        if v["maproot_user"].is_string() {
            v["maproot_group"] = json!(name(&s.maproot_group));
        }
        v["security"] = json!(s.security);
        // (only newer ones know it)
        if s.expose_snapshots {
            v["expose_snapshots"] = json!(true);
        }
        v["path"] = json!(s.path);
        v["enabled"] = json!(true);
    }
    v
}

/// "[EINVAL] sharingnfs_create.hosts: Unable to resolve" without the names of the fields.
fn plain(text: &str) -> String {
    let t = text.trim();
    let t = if t.starts_with('[') { t.split_once("] ").map_or(t, |(_, r)| r) } else { t };
    let t = t.split_once(": ").filter(|(f, _)| !f.contains(' ') && f.contains(['.', '_'])).map_or(t, |(_, r)| r);
    let t = t.trim_start_matches("ERROR - ").trim();
    if t.is_empty() || t.ends_with(['.', '!', '?']) {
        t.into()
    } else {
        format!("{t}.")
    }
}

/// Why the TrueNAS refused something, in its own words.
fn reason(e: &Value) -> String {
    let limit = |v: &Value| v.as_str().is_some_and(|r| r.to_lowercase().contains("rate limit exceeded"));
    if limit(&e["data"]["reason"]) || limit(&e["message"]) {
        return TOO_OFTEN.into();
    }
    if e["code"].as_i64() == Some(-32000) {
        return "The TrueNAS is asked too much at once. Try again in a minute.".into();
    }
    let d = &e["data"];
    if d["errname"] == "EACCES" || d["errname"] == "EPERM" {
        return "This user may not do that on the TrueNAS. Use one with full rights, such as truenas_admin.".into();
    }
    let all: Vec<String> = d["extra"].as_array().into_iter().flatten().filter_map(|x| x.get(1)?.as_str()).map(plain).collect();
    if !all.is_empty() {
        return all.join(" ");
    }
    let r = [&d["reason"], &e["message"]].into_iter().filter_map(|r| r.as_str()).find(|r| !r.trim().is_empty());
    r.map(|r| plain(r.lines().next().unwrap_or(r))).unwrap_or_else(|| "The TrueNAS refused it and did not say why. Alerts on its web page may tell more.".into())
}

/// The snapshot schedule of a dataset that the user wants, beside the one for a backup.
pub(super) async fn plan_night(s: &mut Session, dataset: &str, keep: Option<Keep>) -> Said<()> {
    let ours: Vec<i64> = s.rows::<Value>("pool.snapshottask.query", json!([])).await?.iter().filter(|t| t["dataset"] == dataset && t["naming_schema"] == health::NIGHT).filter_map(|t| t["id"].as_i64()).collect();
    let Some(Keep { days, hour }) = keep else {
        for id in ours {
            if s.call("pool.snapshottask.delete", json!([id, { "fixate_removal_date": true }])).await.is_err() {
                s.call("pool.snapshottask.delete", json!([id])).await?;
            }
        }
        return Ok(());
    };
    let task = json!({ "dataset": dataset, "recursive": false, "lifetime_value": days, "lifetime_unit": "DAY", "naming_schema": health::NIGHT, "enabled": true,
        "schedule": { "minute": "0", "hour": hour.to_string(), "dom": "*", "month": "*", "dow": "*", "begin": "00:00", "end": "23:59" } });
    match ours.first() {
        Some(id) => s.call("pool.snapshottask.update", json!([id, task])).await?,
        None => s.call("pool.snapshottask.create", json!([task])).await?,
    };
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::core::nas::{changes, Wish};

    /// A made-up TrueNAS. It answers calls with `answer`: a result, or an error.
    pub async fn server(answer: impl Fn(&str, &Value) -> Result<Value, Value> + Send + Sync + 'static) -> Nas {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = l.local_addr().unwrap().to_string();
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = l.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut s = tokio_tungstenite::accept_async(tcp).await.unwrap();
                    while let Some(Ok(Message::Text(t))) = s.next().await {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        let _ = s.send(Message::text(r#"{"jsonrpc":"2.0","method":"collection_update","params":{}}"#)).await;
                        let mut a = json!({ "jsonrpc": "2.0", "id": v["id"] });
                        match answer(v["method"].as_str().unwrap(), &v["params"]) {
                            Ok(r) => a["result"] = r,
                            Err(e) => a["error"] = e,
                        }
                        let _ = s.send(Message::text(a.to_string())).await;
                    }
                });
            }
        });
        Nas { address, user: "admin".into(), secret: Secret::Password("secret".into()), pins: Arc::default(), plain: true, idle: Arc::default() }
    }

    fn there(method: &str) -> Value {
        match method {
            "nfs.get_nfs3_clients" => json!([{ "ip": "192.168.1.8", "export": "192.168.1.8:/mnt/tank/music" }]),
            "pool.snapshottask.query" | "replication.query" => json!([]),
            "nfs.get_nfs4_clients" => json!([{ "id": "4", "info": { "address": "192.168.1.9:790", "status": "confirmed" }, "states": [] }]),
            "auth.login_ex" => json!({ "response_type": "SUCCESS" }),
            "core.ping" => json!("pong"),
            "system.info" => json!({ "version": "TrueNAS-25.10.1" }),
            "pool.dataset.query" => json!([
                { "id": "tank", "type": "FILESYSTEM", "mountpoint": "/mnt/tank", "used": { "parsed": 9 }, "available": { "rawvalue": "11" }, "locked": false },
                { "id": "tank/music", "type": "FILESYSTEM", "mountpoint": "/mnt/tank/music", "used": { "parsed": 5, "rawvalue": "5" }, "locked": false },
                { "id": "tank/secret", "type": "FILESYSTEM", "mountpoint": null, "used": { "rawvalue": "7" }, "locked": true },
                { "id": "tank/.system", "type": "FILESYSTEM", "mountpoint": "legacy", "used": {}, "locked": false }]),
            "sharing.smb.query" => json!([{ "id": 1, "name": "music", "path": "/mnt/tank/music", "purpose": "DEFAULT_SHARE", "enabled": true, "options": {} }]),
            "sharing.nfs.query" => json!([]),
            "service.query" => json!([{ "id": 4, "service": "cifs", "state": "RUNNING", "enable": true }, { "id": 9, "service": "nfs", "state": "STOPPED", "enable": false }]),
            "user.query" => json!([{ "id": 70, "uid": 3002, "username": "media", "builtin": false, "group": { "bsdgrp_group": "media" } }, { "id": 2, "username": "daemon", "builtin": true, "group": {} }]),
            "alert.list" | "pool.query" | "disk.query" => json!([]),
            other => panic!("{other}"),
        }
    }

    #[tokio::test]
    async fn old_versions_of_crawlspace_go_and_others_stay() {
        let gone: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = gone.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "pool.snapshot.query" => {
                    assert_eq!(p[0], json!([["snapshot_name", "^", "crawlspace-before-"]]));
                    let v = |id: &str, at: i64| json!({ "id": id, "properties": { "used": { "rawvalue": "5" }, "creation": { "rawvalue": at.to_string() } }, "holds": {} });
                    json!([v("tank/a@crawlspace-before-reset-1", 1), v("tank/b@crawlspace-before-permissions-2", chrono::Utc::now().timestamp()), v("tank/b@mine", 1)])
                }
                "pool.snapshot.delete" => {
                    seen.lock().unwrap().push(p[0].clone());
                    json!(true)
                }
                m => there(m),
            })
        })
        .await;
        assert_eq!((nas.tidy(0).await, nas.tidy(30).await), (Ok(0), Ok(1)));
        // (a dataset or a whole pool is no version)
        assert_eq!(nas.drop_versions(&["tank/a".into(), "tank@x".into(), "tank/a@".into()]).await, (0, None));
        assert_eq!(*gone.lock().unwrap(), ["tank/a@crawlspace-before-reset-1"]);
    }

    #[tokio::test]
    async fn a_dataset_goes_after_its_shares_and_only_alone() {
        let did: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = did.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "sharing.smb.delete" | "pool.dataset.delete" => {
                    seen.lock().unwrap().push((method.into(), p[0].clone()));
                    json!(true)
                }
                m => there(m),
            })
        })
        .await;
        assert!(nas.delete_dataset("tank").await.0.is_err() && nas.delete_dataset("tank/gone").await.0.is_err());
        assert_eq!(nas.delete_dataset("tank/music").await.0, Ok(()));
        assert_eq!(*did.lock().unwrap(), [("sharing.smb.delete".to_string(), json!(1)), ("pool.dataset.delete".into(), json!("tank/music"))]);
    }

    #[tokio::test]
    async fn plans_one_scrub_a_month_for_every_pool() {
        let did: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = did.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "pool.query" => json!([{ "id": 1, "name": "tank" }, { "id": 2, "name": "store" }]),
                "pool.scrub.query" => json!([{ "id": 7, "pool": 1, "enabled": true }, { "id": 8, "pool": 1, "enabled": true }]),
                m if m.starts_with("pool.scrub.") => {
                    seen.lock().unwrap().push((m.into(), p.clone()));
                    json!({})
                }
                m => there(m),
            })
        })
        .await;
        nas.plan_scrubs(15).await.unwrap();
        let first = std::mem::take(&mut *did.lock().unwrap());
        assert_eq!(first[0], ("pool.scrub.update".into(), json!([8, { "enabled": false }])));
        assert_eq!((&first[1].1[0], &first[1].1[1]["schedule"]["dom"]), (&json!(7), &json!("15")));
        assert_eq!((first[2].0.as_str(), &first[2].1[0]["pool"], first.len()), ("pool.scrub.create", &json!(2), 3));
        nas.plan_scrubs(0).await.unwrap();
        assert!(did.lock().unwrap().iter().all(|d| d.1[1] == json!({ "enabled": false })) && did.lock().unwrap().len() == 2);
    }

    #[tokio::test]
    async fn keeps_a_version_each_night_beside_the_backup() {
        let did: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = did.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "pool.snapshottask.query" => json!([
                    { "id": 21, "dataset": "tank/music", "naming_schema": crate::core::copies::SCHEMA, "enabled": true, "lifetime_value": 30, "lifetime_unit": "DAY" },
                    { "id": 22, "dataset": "tank/music", "naming_schema": health::NIGHT, "enabled": true, "lifetime_value": 2, "lifetime_unit": "WEEK", "schedule": { "hour": "3" }, "state": { "state": "FINISHED", "datetime": { "$date": 1_760_000_000_000i64 } } }]),
                m if m.starts_with("pool.snapshottask.") => {
                    seen.lock().unwrap().push((m.into(), p.clone()));
                    json!({ "id": 23 })
                }
                m => there(m),
            })
        })
        .await;
        assert_eq!(nas.nightly(&["tank/music".into()], Some(Keep { days: 30, hour: 2 })).await.unwrap().nights, [health::Night { dataset: "tank/music".into(), days: 14, hour: 3, at: 1_760_000_000 }]);
        nas.nightly(&["tank/other".into()], Some(Keep { days: 14, hour: 2 })).await.unwrap();
        nas.nightly(&["tank/music".into()], None).await.unwrap();
        let l = did.lock().unwrap();
        assert_eq!(l.iter().map(|c| c.0.trim_start_matches("pool.snapshottask.")).collect::<Vec<_>>(), ["update", "create", "delete"]);
        assert_eq!((&l[0].1[0], &l[0].1[1]["lifetime_value"], &l[0].1[1]["schedule"]["hour"], &l[1].1[0]["dataset"]), (&json!(22), &json!(30), &json!("2"), &json!("tank/other")));
        assert_eq!(l[2].1, json!([22, { "fixate_removal_date": true }]));
    }

    #[tokio::test]
    async fn signs_in_once_for_many_jobs() {
        let times: Arc<Mutex<(u32, bool)>> = Arc::default();
        let seen = times.clone();
        let mut nas = server(move |method, p| match method {
            "auth.login_ex" => {
                let mut t = seen.lock().unwrap();
                t.0 += 1;
                // (as TrueNAS says it)
                if t.1 { Err(json!({ "code": -32001, "message": "Method call error", "data": { "error": 16, "errname": "EBUSY", "reason": "[EBUSY] Rate Limit Exceeded" } })) } else { Ok(there(method)) }
            }
            "group.query" => Ok(json!([])),
            "filesystem.getacl" => Ok(json!({ "path": p[0], "acltype": "NFS4", "acl": [] })),
            m => Ok(there(m)),
        })
        .await;
        nas.read().await.unwrap();
        for _ in 0..22 {
            nas.rights(&[]).await.unwrap();
        }
        assert_eq!(times.lock().unwrap().0, 1);
        // two at the same time are two, and one that was left half way is not used again
        {
            let (mut a, b) = (nas.open().await.unwrap(), nas.open().await.unwrap());
            a.open_call = true;
            drop((a, b));
        }
        assert_eq!((times.lock().unwrap().0, nas.idle.lock().unwrap().len()), (2, 1));
        nas.idle.lock().unwrap().clear();
        times.lock().unwrap().1 = true;
        assert_eq!(nas.read().await.unwrap_err(), TOO_OFTEN);
        assert_eq!(times.lock().unwrap().0, 3);
        // with its key, it waits and tries once more
        nas.secret = Secret::Key("1-a".into());
        assert_eq!(nas.read().await.unwrap_err(), TOO_OFTEN);
        assert_eq!(times.lock().unwrap().0, 5);
    }

    #[tokio::test]
    async fn reads_and_changes() {
        let done: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = done.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "sharing.smb.update" | "sharing.nfs.create" | "service.update" => {
                    seen.lock().unwrap().push((method.into(), p.clone()));
                    json!({ "id": 5 })
                }
                "pool.dataset.get_quota" if p[1] == "GROUP" => json!([]),
                "pool.dataset.get_quota" => json!([{ "quota_type": "USER", "id": 4001, "name": null, "used_bytes": 9, "obj_used": 7 }]),
                "service.control" => json!(33),
                "core.get_jobs" => {
                    if p[0][0][0] == "method" {
                        return Ok(json!([]));
                    }
                    assert_eq!(p, &json!([[["id", "=", 33]]]));
                    json!([{ "id": 33, "state": "SUCCESS", "error": null }])
                }
                "pool.snapshot.create" => json!({}),
                "group.create" | "user.create" | "filesystem.setacl" => {
                    seen.lock().unwrap().push((method.into(), p.clone()));
                    json!(33)
                }
                "user.query" if p[0][0][0] == "username" => json!([{ "id": 70, "uid": 3900, "username": p[0][0][2][0] }]),
                "group.query" if p[0][0][0] == "group" => json!([{ "id": 90, "gid": 3900, "name": p[0][0][2][0], "group": p[0][0][2][0] }]),
                "group.query" => json!([{ "id": 90, "gid": 3900, "name": "family", "group": "family" }]),
                "filesystem.getacl" => json!({ "acltype": "NFS4", "gid": 0, "uid": 0, "acl": [{ "tag": "owner@", "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null, "who": null }] }),
                m => there(m),
            })
        })
        .await;
        let r = nas.read().await.unwrap();
        assert_eq!((r.version.as_str(), &r.space[..]), ("25.10.1", &[Space { name: "tank".into(), used: 9, total: 20 }][..]));
        assert_eq!(r.datasets.iter().map(|d| (d.name(), d.used, d.locked)).collect::<Vec<_>>(), [("music", 5, false), ("secret", 7, true)]);
        assert_eq!((r.on.len(), r.people.len(), r.people[0].group.as_str()), (1, 1, "media"));
        assert_eq!(r.guests, [("192.168.1.8".to_string(), Some("/mnt/tank/music".to_string())), ("192.168.1.9".into(), None)]);
        assert_eq!(nas.files(&["/mnt/tank/music".into()]).await.unwrap(), [Files { number: 4001, dataset: "tank/music".into(), files: 7 }]);
        let w = Wish { smb: true, nfs: true, all: Level::Read, network: "192.168.1.0/24".into(), owner: Some((SERVERS.into(), SERVERS.into())), ..Default::default() };
        let all = changes(&r, &r.datasets[0], &w).unwrap();
        let (ok, now) = nas.change(&all, &r.nfs).await;
        assert_eq!(ok, Ok(()));
        assert!(now.is_some());
        // (a share that was not there when the user looked, or one that is gone)
        let gone = Nfs { id: 3, path: "/mnt/tank/music/".into(), ..Default::default() };
        assert!(nas.change(&all, &[gone]).await.0.unwrap_err().starts_with("Somebody else changed"));
        let done = done.lock().unwrap();
        // the number is taken by a group there, so user and group get the next one
        assert_eq!((&done[0].1[0]["gid"], &done[1].1[0]["uid"], &done[1].1[0]["group"]), (&json!(3901), &json!(3901), &json!(33)));
        let done = &done[2..];
        assert_eq!(done[0], ("sharing.smb.update".into(), json!([1, { "purpose": "MULTIPROTOCOL_SHARE", "options": { "purpose": "MULTIPROTOCOL_SHARE" } }])));
        assert_eq!(done[1].1[0]["networks"], json!(["192.168.1.0/24"]));
        assert_eq!(done[1].1[0]["path"], "/mnt/tank/music");
        assert_eq!(done[2], ("service.update".into(), json!(["nfs", { "enable": true }])));
        let acl = &done[3].1[0];
        assert_eq!((&acl["dacl"][1]["tag"], &acl["dacl"][1]["perms"]["BASIC"], &acl["options"]["recursive"]), (&json!("USER"), &json!("READ"), &json!(true)));
    }

    #[tokio::test]
    async fn turns_nfs_on_for_one_server() {
        let made: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = made.clone();
        let wrote: Arc<Mutex<Vec<Value>>> = Arc::default();
        let written = wrote.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "sharing.nfs.query" => json!([]),
                "sharing.nfs.update" => {
                    written.lock().unwrap().push(p.clone());
                    json!({ "id": 8 })
                }
                "sharing.nfs.create" => {
                    seen.lock().unwrap().push(p[0].clone());
                    json!({ "id": 5 })
                }
                "service.update" | "sharing.smb.update" | "group.create" | "user.create" | "pool.snapshot.create" => json!({ "id": 5 }),
                "service.control" | "filesystem.setacl" => json!(33),
                "user.query" => json!([{ "id": 70, "uid": 3900, "username": SERVERS, "group": { "bsdgrp_group": SERVERS } }]),
                "group.query" => json!([{ "id": 90, "gid": 3900, "name": SERVERS, "group": SERVERS }]),
                "core.get_jobs" => json!([{ "id": 33, "state": "SUCCESS", "error": null }]),
                "filesystem.getacl" => json!({ "path": p[0], "acltype": "NFS4", "acl": [] }),
                m => there(m),
            })
        })
        .await;
        assert_eq!(nas.allow("/mnt/tank/music", "Web.lan", true).await, Ok(()));
        // (one from before gets its description, and nothing else)
        let mut r = Reading { nfs: vec![Nfs { id: 8, ro: true, enabled: true, mapall_user: Some(SERVERS.into()), hosts: vec!["a.lan".into()], ..Default::default() }], ..Default::default() };
        nas.describe(&mut r).await;
        assert_eq!((r.nfs[0].comment.as_str(), wrote.lock().unwrap().as_slice()), ("Read Only", &[json!([8, { "comment": "Read Only" }])][..]));
        let made = made.lock().unwrap();
        assert_eq!(made.len(), 1);
        assert_eq!(made[0]["comment"], "Read and Change");
        assert_eq!((&made[0]["hosts"], &made[0]["networks"], &made[0]["ro"], &made[0]["mapall_user"]), (&json!(["web.lan"]), &json!([]), &json!(false), &json!(SERVERS)));
    }

    #[tokio::test]
    async fn sets_up_ssh_and_lets_a_server_write() {
        let done: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = done.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "user.update" | "service.update" | "sharing.nfs.create" | "pool.dataset.create" => {
                    seen.lock().unwrap().push((method.into(), p.clone()));
                    json!({ "id": 5 })
                }
                "user.query" => json!([{ "id": 71, "username": "admin", "builtin": false, "sshpubkey": "ssh-rsa BBB other\n", "group": { "bsdgrp_group": "admin" } }, { "id": 70, "uid": 3002, "username": "media", "group": { "bsdgrp_group": "media" } }]),
                "service.control" => json!(33),
                "core.get_jobs" => json!([{ "id": 33, "state": "SUCCESS", "error": null }]),
                "sharing.nfs.query" => json!([{ "id": 3, "path": "/mnt/tank/music", "enabled": true, "ro": true, "networks": ["192.168.1.0/24"], "hosts": [], "maproot_user": null, "mapall_user": "media", "mapall_group": "media" }]),
                "group.query" => json!([{ "id": 40, "gid": 3002, "group": "media", "name": "media" }]),
                "filesystem.getacl" => json!({ "path": p[0], "acltype": "NFS4", "acl": [] }),
                "filesystem.setacl" => {
                    seen.lock().unwrap().push((method.into(), p.clone()));
                    json!(33)
                }
                "pool.snapshot.create" => json!({}),
                m => there(m),
            })
        })
        .await;
        let (ok, r) = nas.set_up_ssh("ssh-ed25519 AAA me\n").await;
        assert_eq!((ok, r.unwrap().pools), (Ok(()), vec!["tank".to_string()]));
        assert_eq!(nas.set_up_ssh("ssh-rsa BBB me").await.0, Ok(()));
        // (the share is open to all there, and the files are not yet)
        assert_eq!(nas.allow("/mnt/tank/music/", "Web.lan", false).await, Ok(()));
        assert_eq!(nas.allow("/mnt/tank/music/", "Web.lan", true).await, Ok(()));
        assert!(nas.allow("/mnt/tank/none", "web.lan", true).await.is_err());
        assert_eq!(nas.make_dataset("tank/new", "SMB").await.0, Ok(()));
        let done = done.lock().unwrap();
        assert_eq!(done.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(), ["user.update", "service.update", "service.update", "filesystem.setacl", "sharing.nfs.create", "filesystem.setacl", "pool.dataset.create"]);
        assert_eq!(done[0].1, json!([71, { "sshpubkey": "ssh-rsa BBB other\nssh-ed25519 AAA me" }]));
        assert_eq!((&done[4].1[0]["hosts"], &done[4].1[0]["ro"], &done[4].1[0]["mapall_user"]), (&json!(["web.lan"]), &json!(false), &json!("media")));
    }

    /// The top of the dataset lets everybody read, and one folder in it does not.
    #[tokio::test]
    async fn a_closed_folder_inside_is_opened_too() {
        for closed in [true, false] {
            let done: Arc<Mutex<Vec<String>>> = Arc::default();
            let seen = done.clone();
            let nas = server(move |method, p| {
                let read = |on: bool| json!([{ "tag": "everyone@", "type": "ALLOW", "perms": { "BASIC": if on { "READ" } else { "TRAVERSE" } }, "flags": { "BASIC": "INHERIT" }, "id": null }]);
                Ok(match method {
                    "user.query" => json!([{ "id": 70, "uid": 3900, "username": "servers", "group": { "bsdgrp_group": "servers" } }]),
                    "group.query" => json!([{ "id": 40, "gid": 3900, "group": "servers", "name": "servers" }]),
                    "core.get_jobs" => json!([{ "id": 33, "state": "SUCCESS", "error": null }]),
                    "filesystem.listdir" => json!([{ "path": "/mnt/tank/music/a", "type": "DIRECTORY" }, { "path": "/mnt/tank/music/b", "type": "DIRECTORY" }]),
                    "filesystem.getacl" => json!({ "path": p[0], "acltype": "NFS4", "uid": 0, "gid": 0, "acl": read(!closed || p[0] != "/mnt/tank/music/b") }),
                    "pool.snapshot.create" => {
                        seen.lock().unwrap().push(method.into());
                        json!({})
                    }
                    "filesystem.setacl" => {
                        assert_eq!((&p[0]["options"]["recursive"], &p[0]["dacl"][0]["tag"]), (&json!(true), &json!("everyone@")));
                        seen.lock().unwrap().push(method.into());
                        json!(33)
                    }
                    m => there(m),
                })
            })
            .await;
            let grant = Change::Grant { path: "/mnt/tank/music".into(), user: "servers".into(), group: "servers".into(), write: false };
            assert_eq!(nas.change(&[grant], &[]).await.0, Ok(()));
            assert_eq!(*done.lock().unwrap(), if closed { vec!["pool.snapshot.create", "filesystem.setacl"] } else { vec![] });
        }
    }

    #[tokio::test]
    async fn users_groups_and_rights() {
        let done: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = done.clone();
        let nas = server(move |method, p| {
            Ok(match method {
                "user.create" | "user.update" | "group.create" | "group.update" | "user.delete" | "filesystem.setacl" | "pool.snapshot.create" | "pool.dataset.update" => {
                    seen.lock().unwrap().push((method.into(), p.clone()));
                    json!(33)
                }
                "core.get_jobs" => json!([{ "id": 33, "state": "SUCCESS", "error": null }]),
                "user.query" => json!([
                    { "id": 71, "username": "admin", "full_name": "x", "builtin": false, "roles": ["FULL_ADMIN"], "groups": [1], "group": { "id": 80, "bsdgrp_group": "admin" } },
                    { "id": 72, "uid": 3005, "username": "alex", "full_name": "Alex", "builtin": false, "smb": true, "roles": [], "groups": [40, 90], "group": { "id": 81, "bsdgrp_group": "alex" } }]),
                "group.query" => json!([{ "id": 81, "gid": 3001, "name": "alex", "group": "alex" }, { "id": 90, "gid": 3002, "name": "family", "group": "family", "users": [70, 71] }]),
                "sharing.nfs.query" => json!([{ "id": 3, "path": "/mnt/tank/music", "enabled": true, "ro": true, "networks": [], "hosts": [], "mapall_user": "alex", "mapall_group": "alex" }]),
                "filesystem.getacl" => json!({ "path": p[0], "acltype": "NFS4", "gid": 0, "uid": 0, "trivial": false, "acl": [{ "tag": "owner@", "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" }, "id": null, "who": null }] }),
                m => there(m),
            })
        })
        .await;
        let paths = ["/mnt/tank/music".to_string()];
        let r = nas.rights(&paths).await.unwrap();
        assert_eq!(r.members.iter().map(|m| (m.name.as_str(), m.admin, m.smb)).collect::<Vec<_>>(), [("admin", true, false), ("alex", false, true)]);
        assert_eq!(r.groups, [Group { id: 90, gid: 3002, name: "family".into(), admin: false }]);
        assert_eq!(r.acls[&paths[0]].problem(), None);
        let alex = Who::Servers(3005, 3001);
        assert_eq!(r.short(&paths[0]).and_then(|s| s.who()), Some(alex));
        for d in [
            // (alex is whom the servers are, and gets what the share needs without being named)
            Deed::Rights(paths[0].clone(), vec![(Who::Group(3002), Level::Change)]),
            Deed::Person { name: "kim".into(), full_name: String::new(), uid: 4001, smb: true, password: "pw".into(), join: vec![Join { name: "family".into(), gid: 4000 }], leave: vec![] },
            Deed::Person { name: "alex".into(), full_name: String::new(), uid: 4002, smb: true, password: String::new(), join: vec![Join { name: "films".into(), gid: 4003 }], leave: vec!["family".into(), "gone".into()] },
            Deed::Team { group: Join { name: "family".into(), gid: 4000 }, join: vec!["alex".into(), "nobody-here".into()], leave: vec!["admin".into()] },
            // what is as it should be is not written again
            Deed::Person { name: "alex".into(), full_name: String::new(), uid: 4002, smb: true, password: String::new(), join: vec![Join { name: "family".into(), gid: 4000 }], leave: vec![] },
            Deed::DropPerson("not-there".into()),
        ] {
            assert_eq!(nas.deed(&d, &paths).await.0, Ok(()));
        }
        // nothing is made without a password, or with the number of somebody else
        let kim = |uid, password: &str| Deed::Person { name: "kim".into(), full_name: String::new(), uid, smb: true, password: password.into(), join: vec![], leave: vec![] };
        assert!(nas.deed(&kim(4001, ""), &paths).await.0.unwrap_err().contains("Type the password"));
        assert!(nas.deed(&kim(3005, "pw"), &paths).await.0.unwrap_err().contains("belongs to the user alex"));
        assert!(nas.deed(&Deed::DropPerson("alex".into()), &paths).await.0.unwrap_err().contains("by NFS"));
        assert!(nas.deed(&Deed::DropPerson("admin".into()), &paths).await.0.unwrap_err().contains("runs this TrueNAS"));
        // a whole pool is never reset, and what TrueNAS keeps for itself neither
        let reset = |p: &str| Deed::Reset(vec![p.into()], vec![(Who::Group(3002), Level::Read)]);
        for p in ["/mnt/tank", "/mnt/tank/ix-apps/x", "/etc"] {
            assert!(nas.deed(&reset(p), &paths).await.0.unwrap_err().contains("Only datasets"));
        }
        assert_eq!(done.lock().unwrap().len(), 7);
        assert_eq!(nas.deed(&reset(&paths[0]), &paths).await.0, Ok(()));
        let done = done.lock().unwrap();
        assert_eq!(done[1].1[0]["options"], json!({ "recursive": true, "traverse": false }));
        assert_eq!(done[1].1[0]["dacl"][1], json!({ "tag": "GROUP", "type": "ALLOW", "perms": { "BASIC": "MODIFY" }, "flags": { "BASIC": "INHERIT" }, "id": 3002 }));
        assert_eq!(done[1].1[0]["dacl"][2], json!({ "tag": "USER", "type": "ALLOW", "perms": { "BASIC": "READ" }, "flags": { "BASIC": "INHERIT" }, "id": 3005 }));
        assert_eq!(done[2].1[0], json!({ "name": "kim", "gid": 4001, "smb": false }));
        let kim = &done[3].1[0];
        assert_eq!((&kim["full_name"], &kim["uid"], &kim["group"], &kim["groups"]), (&json!("kim"), &json!(4001), &json!(33), &json!([90])));
        assert_eq!(done[4].1[0], json!({ "name": "films", "gid": 4003, "smb": true }));
        assert_eq!(done[5].1, json!([72, { "groups": [40, 33] }]));
        assert_eq!(done[6].1, json!([90, { "users": [70, 72] }]));
        // the snapshot comes first
        assert_eq!((done[7].0.as_str(), &done[7].1[0]["dataset"]), ("pool.snapshot.create", &json!("tank/music")));
        let set = &done[8].1[0];
        assert_eq!((&set["uid"], &set["gid"], &set["options"]["traverse"], &set["options"]["recursive"]), (&json!(0), &json!(0), &json!(false), &json!(true)));
        assert_eq!(set["dacl"].as_array().unwrap().iter().map(|e| (e["tag"].as_str().unwrap(), e["id"].as_i64())).collect::<Vec<_>>(), [("owner@", None), ("group@", None), ("GROUP", Some(3002)), ("USER", Some(3005))]);
        assert_eq!(done.len(), 9);
    }

    #[tokio::test]
    async fn a_take_over_that_fails_halfway_is_undone() {
        let shares = Arc::new(Mutex::new(vec![(1, "a.lan"), (2, "b.lan"), (3, "c.lan")]));
        let done: Arc<Mutex<Vec<String>>> = Arc::default();
        let (all, log) = (shares.clone(), done.clone());
        let nas = server(move |method, p| {
            let mut all = all.lock().unwrap();
            if !method.contains("query") && !method.contains("getacl") && !method.starts_with("auth") && !method.starts_with("core") && !method.starts_with("system") {
                log.lock().unwrap().push(method.into());
            }
            Ok(match method {
                "sharing.nfs.query" => all.iter().map(|(id, host)| json!({ "id": id, "path": "/mnt/tank/music", "enabled": true, "ro": false, "hosts": [host], "networks": [], "security": [] })).collect(),
                "sharing.nfs.delete" => {
                    all.retain(|s| json!(s.0) != p[0]);
                    json!(true)
                }
                "sharing.nfs.create" if p[0]["ro"] == true => {
                    all.push((8, "net"));
                    json!({ "id": 8 })
                }
                "sharing.nfs.create" => {
                    assert_eq!((&p[0]["enabled"], &p[0]["ro"]), (&json!(true), &json!(false)));
                    all.push((9, if p[0]["hosts"][0] == "b.lan" { "b.lan" } else { "c.lan" }));
                    json!({ "id": 9 })
                }
                "sharing.nfs.update" => return Err(json!({ "code": -32001, "data": { "errname": "EINVAL", "reason": "Unable to resolve host 'c.lan'" } })),
                "filesystem.getacl" => json!({ "path": p[0], "acltype": "NFS4", "acl": [{ "tag": "owner@", "id": -1, "type": "ALLOW", "perms": { "BASIC": "FULL_CONTROL" }, "flags": { "BASIC": "INHERIT" } }] }),
                "filesystem.setacl" | "pool.snapshot.create" => json!(5),
                "core.get_jobs" => json!([{ "state": "SUCCESS" }]),
                "user.query" => json!([{ "id": 5, "uid": 3900, "username": "servers", "group": { "bsdgrp_group": "servers" } }]),
                "group.query" => json!([{ "id": 6, "gid": 3900, "group": "servers", "name": "servers" }]),
                m => there(m),
            })
        })
        .await;
        let seen: Vec<Nfs> = [(1, "a.lan"), (2, "b.lan"), (3, "c.lan")].map(|(id, h)| Nfs { id, path: "/mnt/tank/music".into(), enabled: true, hosts: vec![h.into()], ..Default::default() }).to_vec();
        let share = |id, ro| Nfs { id, path: "/mnt/tank/music".into(), enabled: true, ro, hosts: if ro { vec![] } else { vec!["a.lan".into(), "b.lan".into(), "c.lan".into()] }, ..Default::default() };
        let grant = Change::GrantAll { path: "/mnt/tank/music".into(), user: "servers".into(), group: "servers".into(), write: true };
        let (said, _) = nas.change(&[grant, Change::DropNfs(2), Change::DropNfs(3), Change::MakeNfs(share(0, true)), Change::SetNfs(share(1, false))], &seen).await;
        let why = said.unwrap_err();
        assert!(why.contains("Unable to resolve host 'c.lan'") && why.ends_with("The NFS shares are as they were before."), "{why}");
        let done = done.lock().unwrap();
        assert_eq!(done[..2], ["pool.snapshot.create", "filesystem.setacl"]);
        let mut hosts: Vec<_> = shares.lock().unwrap().iter().map(|s| s.1).collect();
        hosts.sort();
        assert_eq!(hosts, ["a.lan", "b.lan", "c.lan"]);
    }

    #[tokio::test]
    async fn no_reset_without_a_snapshot() {
        let nas = server(|method, p| match method {
            "pool.snapshot.create" | "zfs.snapshot.create" => Err(json!({ "code": -32001, "data": { "errname": "ENOSPC", "reason": "out of space" } })),
            "filesystem.getacl" => Ok(json!({ "path": p[0], "acltype": "DISABLED", "gid": 7, "uid": 8, "acl": [] })),
            "filesystem.setacl" | "pool.dataset.update" => panic!("changed"),
            "sharing.nfs.query" | "core.get_jobs" | "group.query" => Ok(json!([])),
            m => Ok(there(m)),
        })
        .await;
        let why = nas.deed(&Deed::Reset(vec!["/mnt/tank/music".into()], vec![]), &[]).await.0.unwrap_err();
        assert!(why.starts_with("tank/music: There is no snapshot, so nothing was changed."), "{why}");
    }

    #[tokio::test]
    async fn files_are_changed_only_after_a_snapshot() {
        let nas = |running: bool| server(move |method, p| match method {
            "pool.snapshot.create" | "zfs.snapshot.create" => Err(json!({ "code": -32001, "data": { "errname": "ENOSPC", "reason": "out of space" } })),
            "filesystem.getacl" => Ok(json!({ "path": p[0], "acltype": "NFS4", "acl": [] })),
            "core.get_jobs" => Ok(if running { json!([{ "id": 1, "method": "filesystem.setacl", "state": "RUNNING" }]) } else { json!([]) }),
            "filesystem.setacl" => panic!("changed"),
            m => Ok(there(m)),
        });
        let rights = Deed::Rights("/mnt/tank/music".into(), vec![(Who::Group(5000), Level::Read)]);
        assert!(nas(false).await.deed(&rights, &[]).await.0.unwrap_err().starts_with("There is no snapshot"));
        assert!(nas(true).await.deed(&rights, &[]).await.0.unwrap_err().contains("still changing the permissions"));
        // several datasets: each says why, and an account that can't be changed stops the rest
        let more = |first| Deed::Several(vec![first, Deed::Reset(vec!["/mnt/tank/films".into()], vec![])]);
        let why = nas(false).await.deed(&more(rights), &[]).await.0.unwrap_err();
        assert!(why.starts_with("tank/music, tank/films: There is no snapshot"), "{why}");
        let why = nas(false).await.deed(&more(Deed::DropPerson("daemon".into())), &[]).await.0.unwrap_err();
        assert!(!why.contains("tank/films"), "{why}");
    }

    #[tokio::test]
    async fn makes_its_own_key_and_tells_why_not() {
        let key = format!("7-{}", "aB3d".repeat(16));
        let k = key.clone();
        let nas = server(move |method, p| match method {
            "api_key.create" => {
                assert_eq!(p[0], json!({ "name": "Crawlspace", "username": "admin" }));
                Ok(json!({ "id": 7, "key": k }))
            }
            "auth.login_ex" if p[0]["password"] == "wrong" => Ok(json!({ "response_type": "AUTH_ERR" })),
            "auth.login_ex" if p[0]["password"] == "two" => Ok(json!({ "response_type": "OTP_REQUIRED" })),
            m => Ok(there(m)),
        })
        .await;
        assert_eq!(nas.make_key("Crawlspace").await, Ok(key.clone()));
        assert!(matches!(Secret::typed(&format!(" {key}\n")), Secret::Key(k) if k == key));
        assert!(matches!(Secret::typed("7-short"), Secret::Password(_)));
        let with = |p: &str| Nas { secret: Secret::Password(p.into()), address: nas.address.clone(), user: "admin".into(), pins: Arc::default(), plain: true, idle: Arc::default() };
        assert!(with("wrong").make_key("x").await.unwrap_err().contains("user name and password"));
        assert!(with("two").make_key("x").await.unwrap_err().contains("API key"));
        let away = Nas { address: "127.0.0.1:1".into(), ..with("x") };
        assert!(away.read().await.unwrap_err().contains("does not answer"));
    }

    #[test]
    fn refusals_in_its_own_words() {
        let e = json!({ "code": -32001, "message": "Method call error", "data": { "errname": "EINVAL", "reason": "[EINVAL] sharingnfs_create.hosts: Unable to resolve host 'x'\n",
            "extra": [["sharingnfs_create.hosts", "Unable to resolve host 'x'", 22], ["sharingnfs_create.path", "ERROR - Export conflict.", 22]] } });
        assert_eq!(reason(&e), "Unable to resolve host 'x'. Export conflict.");
        assert_eq!(plain("[EFAULT] nfs_x.path: No such thing"), "No such thing.");
        assert_eq!(plain("Share: this one"), "Share: this one.");
        assert!(reason(&json!({ "code": -32001, "data": { "errname": "EACCES" } })).contains("may not"));
        assert_eq!(reason(&json!({ "code": -1, "message": "Odd" })), "Odd.");
    }

    /// Users and groups that change by what is asked. Each user: id, uid, name; group: id, gid,
    /// name, users.
    type Users = (Vec<(i64, i64, String)>, Vec<(i64, i64, String, Vec<i64>)>);

    async fn with_users(all: Arc<Mutex<Users>>, refuse: &'static str, dacl: Arc<Mutex<Value>>) -> Nas {
        server(move |method, p| {
            let (users, groups) = &mut *all.lock().unwrap();
            if method == refuse {
                return Err(json!({ "code": -32001, "data": { "errname": "EINVAL", "reason": "No" } }));
            }
            let asked = p[0][0][2].as_i64().filter(|_| p[0][0][1] == "=" && p[0][0][0] != "local");
            Ok(match method {
                "user.query" => users.iter().filter(|u| asked.is_none_or(|n| u.1 == n)).map(|(id, uid, name)| json!({ "id": id, "uid": uid, "username": name, "smb": true, "groups": groups.iter().filter(|g| g.3.contains(id)).map(|g| g.0).collect::<Vec<_>>(), "group": {} })).collect(),
                "group.query" => groups.iter().filter(|g| asked.is_none_or(|n| g.1 == n)).map(|(id, gid, name, users)| json!({ "id": id, "gid": gid, "name": name, "group": name, "users": users })).collect(),
                "group.create" => {
                    let id = groups.iter().map(|g| g.0).max().unwrap() + 1;
                    groups.push((id, p[0]["gid"].as_i64().unwrap(), p[0]["name"].as_str().unwrap().into(), vec![]));
                    json!(id)
                }
                "user.create" => {
                    users.push((99, p[0]["uid"].as_i64().unwrap(), p[0]["username"].as_str().unwrap().into()));
                    groups.iter_mut().filter(|g| p[0]["groups"].as_array().unwrap().contains(&json!(g.0))).for_each(|g| g.3.push(99));
                    json!({ "id": 99 })
                }
                "user.update" => {
                    users.iter_mut().filter(|u| json!(u.0) == p[0]).for_each(|u| u.2 = p[1]["username"].as_str().unwrap().into());
                    json!({})
                }
                "group.update" => {
                    for g in groups.iter_mut().filter(|g| json!(g.0) == p[0]) {
                        if let Some(n) = p[1]["name"].as_str() {
                            g.2 = n.into();
                        }
                        if let Some(u) = p[1]["users"].as_array() {
                            g.3 = u.iter().filter_map(|u| u.as_i64()).collect();
                        }
                    }
                    json!(1)
                }
                "user.delete" => {
                    let name = users.iter().find(|u| json!(u.0) == p[0]).unwrap().2.clone();
                    users.retain(|u| json!(u.0) != p[0]);
                    groups.retain(|g| g.2 != name);
                    groups.iter_mut().for_each(|g| g.3.retain(|u| json!(u) != p[0]));
                    json!(1)
                }
                "group.delete" => {
                    groups.retain(|g| json!(g.0) != p[0]);
                    json!(1)
                }
                "filesystem.getacl" if dacl.lock().unwrap().is_array() => json!({ "path": p[0], "acltype": "NFS4", "acl": *dacl.lock().unwrap() }),
                "filesystem.getacl" => json!({ "path": p[0], "acltype": "NFS4", "acl": [{ "tag": "GROUP", "id": 3001, "type": "ALLOW", "perms": { "BASIC": "MODIFY" }, "flags": { "BASIC": "INHERIT" } }] }),
                "filesystem.setacl" => {
                    *dacl.lock().unwrap() = p[0]["dacl"].clone();
                    json!(5)
                }
                "core.get_jobs" => json!([{ "id": 5, "state": "SUCCESS" }]),
                "sharing.nfs.query" => json!([{ "id": 1, "path": "/mnt/tank/music", "enabled": true, "mapall_user": "media" }]),
                "pool.dataset.query" => json!([{ "id": "tank/music", "type": "FILESYSTEM", "mountpoint": "/mnt/tank/music", "used": {}, "locked": refuse == "locked" }]),
                "filesystem.listdir" => json!([]),
                "pool.snapshot.create" => json!({}),
                m => there(m),
            })
        })
        .await
    }

    #[tokio::test]
    async fn a_new_number_for_a_person_and_a_group() {
        let start: Users = (vec![(1, 3000, "alex".into()), (2, 3002, "media".into())], vec![(10, 3000, "alex".into(), vec![]), (11, 3001, "family".into(), vec![1, 2])]);
        let all = Arc::new(Mutex::new(start.clone()));
        let dacl = Arc::new(Mutex::new(Value::Null));
        let nas = with_users(all.clone(), "", dacl.clone()).await;
        let person = |name: &str, password: &str| Deed::Renumber(Box::new(Deed::Person { name: name.into(), full_name: String::new(), uid: 4000, smb: true, password: password.into(), join: vec![], leave: vec![] }));
        assert!(nas.deed(&person("alex", ""), &[]).await.0.unwrap_err().contains("Type a password"));
        assert!(nas.deed(&person("media", "pw"), &[]).await.0.unwrap_err().contains("by NFS"));
        assert_eq!(*all.lock().unwrap(), start);
        let Deed::Renumber(alex) = person("alex", "pw") else { unreachable!() };
        let set = |v: Value| *dacl.lock().unwrap() = v;
        set(json!([{ "tag": "USER", "type": "ALLOW", "perms": { "BASIC": "READ" }, "flags": { "BASIC": "INHERIT" }, "id": 3000 }]));
        assert_eq!(nas.deed(&Deed::Renumber(alex), &[]).await.0, Ok(()));
        // what they had directly goes along
        assert!(dacl.lock().unwrap().as_array().unwrap().iter().any(|e| e["tag"] == "USER" && e["id"] == 4000) && !dacl.lock().unwrap().to_string().contains("3000"));
        set(Value::Null);
        // still in its group, and nothing of the old one is left
        assert_eq!(*all.lock().unwrap(), (vec![(2, 3002, "media".into()), (99, 4000, "alex".into())], vec![(11, 3001, "family".into(), vec![2, 99]), (12, 4000, "alex".into(), vec![])]));
        let team = Deed::Renumber(Box::new(Deed::Team { group: Join { name: "family".into(), gid: 4001 }, join: vec!["alex".into()], leave: vec![] }));
        assert_eq!(nas.deed(&team, &[]).await.0, Ok(()));
        assert_eq!(all.lock().unwrap().1, [(12, 4000, "alex".into(), vec![]), (13, 4001, "family".into(), vec![99, 2])]);
        let ids: Vec<i64> = dacl.lock().unwrap().as_array().unwrap().iter().filter_map(|e| e["id"].as_i64()).filter(|i| *i > 0).collect();
        assert_eq!(ids, [4001]);
        // when it fails, all is as before
        for refuse in ["user.create", "group.create"] {
            let all = Arc::new(Mutex::new(start.clone()));
            let nas = with_users(all.clone(), refuse, dacl.clone()).await;
            assert!(nas.deed(&person("alex", "pw"), &[]).await.0.unwrap_err().ends_with("alex keeps the old number."), "{refuse}");
            assert_eq!(*all.lock().unwrap(), start, "{refuse}");
        }
        // what can't be seen stops it before anything is changed
        let all = Arc::new(Mutex::new(start.clone()));
        let nas = with_users(all.clone(), "locked", dacl.clone()).await;
        assert!(nas.deed(&person("alex", "pw"), &[]).await.0.unwrap_err().starts_with("tank/music is locked"));
        assert_eq!(*all.lock().unwrap(), start);
        // a dataset that can't be changed keeps the old one, and nothing is lost
        *dacl.lock().unwrap() = json!([{ "tag": "USER", "type": "ALLOW", "perms": { "BASIC": "READ" }, "flags": { "BASIC": "INHERIT" }, "id": 3000 }]);
        let nas = with_users(all.clone(), "filesystem.setacl", dacl.clone()).await;
        let why = nas.deed(&person("alex", "pw"), &[]).await.0.unwrap_err();
        assert!(why.contains("not all permissions yet. tank/music: No.") && why.contains("So alex-old stays"), "{why}");
        assert!(all.lock().unwrap().0.contains(&(1, 3000, "alex-old".into())));
        // deleting it later gives the rest to the new one first
        let nas = with_users(all.clone(), "", dacl.clone()).await;
        assert_eq!(nas.deed(&Deed::DropPerson("alex-old".into()), &[]).await.0, Ok(()));
        assert!(!all.lock().unwrap().0.iter().any(|u| u.2 == "alex-old") && dacl.lock().unwrap().to_string().contains("4000"));
        // one that stopped before there was a new one gets its name back
        let all = Arc::new(Mutex::new((vec![(1, 3000, "alex-old".into())], vec![(10, 3000, "alex-old".into(), vec![]), (11, 4000, "alex".into(), vec![])])));
        *dacl.lock().unwrap() = json!([{ "tag": "USER", "type": "ALLOW", "perms": { "BASIC": "READ" }, "flags": { "BASIC": "INHERIT" }, "id": 3000 }]);
        let nas = with_users(all.clone(), "", dacl.clone()).await;
        assert!(nas.deed(&Deed::DropPerson("alex-old".into()), &[]).await.0.unwrap_err().contains("still has permissions in tank/music"));
        assert_eq!(nas.deed(&person("alex", "pw"), &[]).await.0, Ok(()));
        assert_eq!(all.lock().unwrap().0, [(99, 4000, "alex".into())]);
        // whom servers are by NFS stays
        let nas = with_users(Arc::new(Mutex::new(start.clone())), "", dacl.clone()).await;
        assert!(nas.deed(&Deed::DropPerson("media".into()), &[]).await.0.unwrap_err().contains("by NFS"));
        *dacl.lock().unwrap() = Value::Null;
        // users and groups have numbers of their own: a group with the number of the user is no
        // problem, and the own group of the user gets another one
        let there: Users = (vec![(2, 3002, "media".into())], vec![(11, 3000, "readers".into(), vec![])]);
        let all = Arc::new(Mutex::new(there));
        let nas = with_users(all.clone(), "", dacl.clone()).await;
        let kim = |uid| Deed::Person { name: "kim".into(), full_name: String::new(), uid, smb: true, password: "pw".into(), join: vec![Join { name: "readers".into(), gid: 3000 }], leave: vec![] };
        assert_eq!(nas.deed(&kim(3000), &[]).await.0, Ok(()));
        assert_eq!(*all.lock().unwrap(), (vec![(2, 3002, "media".into()), (99, 3000, "kim".into())], vec![(11, 3000, "readers".into(), vec![99]), (12, 4000, "kim".into(), vec![])]));
        // who has the number
        let nas = with_users(Arc::new(Mutex::new(start.clone())), "", dacl).await;
        let kim = Deed::Person { name: "kim".into(), full_name: String::new(), uid: 3000, smb: true, password: "pw".into(), join: vec![], leave: vec![] };
        assert_eq!(nas.deed(&kim, &[]).await.0.unwrap_err(), "The number 3000 of kim belongs to the user alex there. Open kim and press Give a New Number.");
    }
}
