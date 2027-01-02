//! Looks after an Ubuntu server over SSH, and takes a snapshot on Proxmox before updates.

use crate::core::apps::{self, App, Kind, Power};
use crate::core::create::{Setup, WRONG_MACHINE};
use crate::core::ssh::{self, KeyState};
use crate::core::ubuntu::*;
use crate::core::watch::Space;
use crate::core::work::{progress_script, read_progress, Progress, Source, Work};
use crate::core::machines::Action;
use crate::net::create::{talk, talk_steps, Ssh};
use crate::net::nas::Nas;
use crate::net::proxmox::{Client, Error};
use reqwest::Method;
use std::sync::Arc;
use std::time::Duration;

/// How long the snapshots from before updates are kept, and those from before a new release.
const KEPT: i64 = 7 * 24 * 3600;
const KEPT_UPGRADE: i64 = 30 * 24 * 3600;
/// How often to look how far updates or an upgrade are.
const LOOK: Duration = Duration::from_secs(5);
const OURS: &str = "crawlspace-";
const UPGRADES: &str = "crawlspace-release-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Check,
    Update,
    Restart,
    /// To this release.
    Upgrade(String),
    Apply(Difference),
    /// Turns on a source of packages, by its id, and what it is called.
    TurnOn(String, String),
    Add(Share),
    Mount(String),
    Remove(String),
    /// Also when its NAS is gone.
    ForceRemove(String),
    /// Through Proxmox, for a server that takes no SSH.
    ForceRestart,
    /// The lines of a share that `Remove` took out, for this folder, come back.
    PutBack(String, String),
    /// This folder shows another share from now on.
    /// The last: also when the old one does not come off cleanly.
    Replace(String, Share, bool),
    /// Starts, stops or restarts what Ubuntu did not bring, by its id.
    App(Kind, String, Power),
    /// Whether the server starts it when it starts.
    AppBoot(Kind, String, bool),
    /// The newest image under the same name, for a container.
    AppUpdate(String),
    /// Uses the new room of a disk that Proxmox made larger, by its slot there.
    GrowDisk(String),
}

impl Job {
    pub fn busy(&self) -> String {
        match self {
            Job::Check => "Checking…".into(),
            Job::Update => "Installing updates…".into(),
            Job::Restart => "Restarting…".into(),
            Job::Upgrade(to) if to.is_empty() => "Upgrading…".into(),
            Job::Upgrade(to) => format!("Upgrading to {to}…"),
            Job::TurnOn(_, site) => format!("Turning on {site}…"),
            Job::Apply(d) => format!("{}…", d.title()),
            Job::Add(s) => format!("Mounting {}…", s.target()),
            Job::Mount(t) => format!("Mounting {t}…"),
            Job::Remove(t) | Job::ForceRemove(t) => format!("Removing {t}…"),
            Job::ForceRestart => "Restarting…".into(),
            Job::PutBack(t, _) => format!("Putting {t} back…"),
            Job::Replace(t, ..) => format!("Changing {t}…"),
            Job::App(kind, id, power) => power.busy(apps::name(id, *kind)),
            Job::AppBoot(kind, id, _) => format!("Changing {}…", apps::name(id, *kind)),
            Job::AppUpdate(id) => format!("Updating {id}…"),
            Job::GrowDisk(_) => "Using the new room of the disk…".into(),
        }
    }

    /// Only its apps are others after it.
    pub fn is_app(&self) -> bool {
        matches!(self, Job::App(..) | Job::AppBoot(..) | Job::AppUpdate(_))
    }

    /// Only what is mounted is another one after it, so only that is looked at.
    pub fn is_share(&self) -> bool {
        matches!(self, Job::Add(_) | Job::Mount(_) | Job::Remove(_) | Job::ForceRemove(_) | Job::PutBack(..) | Job::Replace(..))
    }
}

/// What is told while a job runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    /// What it does now, in a few words.
    Step(String),
    /// How far that is.
    Progress(Progress),
}

/// The virtual machine that a server is, for snapshots.
pub struct Machine {
    pub client: Arc<Client>,
    pub node: String,
    pub vmid: u32,
}

/// Everything around a job.
pub struct Around {
    /// user@host
    pub target: String,
    pub setup: Setup,
    /// /etc/fstab as it was at the last check.
    pub fstab: String,
    pub machine: Option<Machine>,
    pub snapshot: bool,
    /// The shares that were mounted at the last check.
    pub mounted: Vec<String>,
    /// The TrueNAS of a new share, if it is connected here.
    pub nas: Option<Arc<Nas>>,
    pub ssh: Arc<dyn Ssh>,
    /// Goes before each script: ends it on any other server than the one that is meant. Set by
    /// `run` and `compare`.
    pub guard: std::sync::OnceLock<String>,
}

impl Around {
    /// A name in DNS can lead to another server than the machine that Proxmox takes the snapshot of.
    /// The network cards say which one it is.
    async fn watch_out(&self) -> Result<(), String> {
        let Some(m) = &self.machine else { return Ok(()) };
        if self.guard.get().is_some() {
            return Ok(());
        }
        let macs = m.client.config(&m.node, m.vmid).await.map_err(|e| format!("Proxmox did not say which machine this is, so nothing was done. {}", e.for_people()))?.macs;
        let _ = self.guard.set(guard(&macs));
        Ok(())
    }
}

fn guard(macs: &[String]) -> String {
    let all: String = macs.iter().filter(|m| m.chars().all(|c| c.is_ascii_hexdigit() || c == ':')).map(|m| format!(" -e {m}")).collect();
    if all.is_empty() { String::new() } else { format!("grep -qixF{all} /sys/class/net/*/address || exit {WRONG_MACHINE}\n") }
}

/// Whether a share has what is mounted at a folder now, in words.
pub async fn compare(a: &Around, target: &str, s: &Share) -> Result<(String, bool), String> {
    a.watch_out().await?;
    compared(&root(a, compare_script(target, s)).await?).ok_or("The server gave an answer that Crawlspace does not understand.".into())
}

/// The shares and drives of a server now, without a sign of it anywhere.
pub async fn watch(a: &Around) -> Option<Report> {
    a.watch_out().await.ok()?;
    read_report(&root(a, watch_script()).await.ok()?)
}

/// What runs on a server now that Ubuntu did not bring, without a sign of it anywhere.
pub async fn apps(a: &Around) -> Option<Vec<App>> {
    a.watch_out().await.ok()?;
    apps::read_list(&root(a, apps::list_script()).await.ok()?)
}

/// What the page of an app shows besides: only its log, or everything.
pub async fn details(a: &Around, kind: Kind, id: &str, all: bool) -> Option<apps::Details> {
    a.watch_out().await.ok()?;
    apps::read_details(&root(a, apps::about_script(kind, id, all)).await.ok()?)
}

/// Does the job and checks the server afterwards. After a job on an app or a share it only looks at
/// those, so the report has nothing else then. The second is what the check found, if it did.
pub async fn run(job: Job, a: &Around, say: impl Fn(Told) + Send + Sync) -> (Result<(), String>, Option<Report>) {
    // (one that is stuck takes the connection, and then says nothing for good)
    if matches!(job, Job::Check) || job.is_share() {
        let up = talk_steps(&a.ssh, ssh::run_args(&a.target, "sudo -n true </dev/null"), String::new(), PATIENCE, &|_| {}).await;
        if up.is_ok_and(|s| s.code.is_none() || s.code == Some(255) && ssh::key_state(s.code, &s.messages) == KeyState::NoAnswer) {
            return (Err(why(None).into()), None);
        }
    }
    let done = match a.watch_out().await {
        // (a check changes nothing)
        Err(why) if job != Job::Check => return (Err(why), None),
        _ => act(&job, a, &say).await,
    };
    let (note, done) = match done {
        Ok(note) => (note, Ok(())),
        Err(why) => (String::new(), Err(why)),
    };
    if let Err(why) = &done {
        log::warn!("{}: {}: {why}", a.target, job.busy());
        // nobody there: a check would only take as long again
        if job == Job::Check || why == crate::core::ubuntu::why(None) {
            return (done, None);
        }
    }
    if job.is_app() {
        let report = apps(a).await.map(|apps| Report { apps: Some(apps), ..Default::default() });
        return (done, report);
    }
    if job != Job::Check {
        say(Told::Step(Job::Check.busy()));
    }
    let now = if job.is_share() { shares(a).await } else { check(a).await };
    match now {
        Ok(mut r) => {
            r.note = note;
            let lost: Vec<&str> = r.mounts.iter().filter(|m| m.state != MountState::Mounted && a.mounted.contains(&m.target)).map(|m| m.target.as_str()).collect();
            match (&job, &done) {
                (Job::Upgrade(_), Ok(())) if !lost.is_empty() => (Err(format!("The upgrade is done, but {} did not come back. Press Mount below.", lost.join(" and "))), Some(r)),
                _ => (done, Some(r)),
            }
        }
        Err(why) => (done.and(Err(why)), None),
    }
}

/// Gives back what is good to know about it, or "".
async fn act(job: &Job, a: &Around, say: &(impl Fn(Told) + Send + Sync)) -> Result<String, String> {
    let none = |()| String::new();
    let edit = |new: Option<String>, change, target: &str| new.map(|n| fstab_script(&a.fstab, &n, change, target)).ok_or(why(Some(30)).to_string());
    let script = match job {
        Job::Check => return Ok(String::new()),
        Job::Update => {
            if let (Some(m), true) = (&a.machine, a.snapshot) {
                say(Told::Step("Taking a snapshot…".into()));
                m.snapshot(false).await?;
            }
            say(Told::Step(job.busy()));
            return follow(a, update_script(false, false), say).await.map(none);
        }
        Job::Restart => return restart(a, say, 5).await.map(none),
        Job::Upgrade(to) => return upgrade(a, to, say).await.map(none),
        Job::Apply(d) => d.script(&a.setup),
        Job::TurnOn(id, _) => source_script(id),
        Job::Add(s) => {
            let script = edit(Some(add(&a.fstab, s)?), Change::Add, &s.target())?;
            // (the share may be made in another way, so the mount shows whether it works)
            if let Some(Err(why)) = allow(a, s, say).await {
                say(Told::Step(job.busy()));
                return root_steps(a, script, &|_| {}).await.map(|_| String::new()).map_err(|e| format!("{e} {why}"));
            }
            script
        }
        Job::App(kind, id, power) => apps::power_script(*kind, id, *power),
        Job::AppBoot(kind, id, on) => apps::boot_script(*kind, id, *on),
        Job::AppUpdate(id) => apps::update_script(id),
        Job::GrowDisk(slot) => grow_script(slot),
        Job::Mount(t) => mount_script(t),
        // (it can be there again)
        Job::PutBack(t, _) if a.fstab.lines().any(|l| mounts(l).iter().any(|m| m.target == *t)) => mount_script(t),
        Job::PutBack(t, lines) => edit(Some(put_back(&a.fstab, lines)), Change::PutBack, t)?,
        Job::Remove(t) => edit(remove(&a.fstab, t), Change::Remove, t)?,
        Job::ForceRemove(t) => edit(remove(&a.fstab, t), Change::ForceRemove, t)?,
        Job::ForceRestart => return force_restart(a, say).await.map(none),
        Job::Replace(t, s, force) => {
            let script = edit(replace(&a.fstab, t, s), if *force { Change::ForceReplace } else { Change::Replace }, t)?;
            match allow(a, s, say).await {
                Some(Err(why)) if !s.read_only => return Err(format!("Nothing was changed on the server. {why}")),
                Some(Err(why)) => log::warn!("{why}"),
                _ => {}
            }
            script
        }
    };
    say(Told::Step(job.busy()));
    let said = root_steps(a, script, &|s| say(Told::Step(format!("{}: {}{}…", job.busy().trim_end_matches('…'), s[..1].to_lowercase(), &s[1..])))).await?;
    Ok(match job {
        Job::Remove(t) | Job::ForceRemove(t) | Job::Replace(t, ..) => left_over(&said, t).unwrap_or_default(),
        _ => String::new(),
    })
}

/// Runs updates, and tells meanwhile how far they are.
async fn follow(a: &Around, script: String, say: &(impl Fn(Told) + Send + Sync)) -> Result<(), String> {
    let work = root(a, script);
    tokio::pin!(work);
    let look = async {
        loop {
            tokio::time::sleep(LOOK).await;
            if let Some(p) = progress(a, false).await {
                say(Told::Progress(p));
            }
        }
    };
    tokio::select! {
        done = &mut work => done.map(|_| ()),
        () = look => unreachable!(),
    }
}

/// None if there is nothing to tell, which is no problem of the work itself.
async fn progress(a: &Around, upgrade: bool) -> Option<Progress> {
    read_progress(&root(a, progress_script(upgrade)).await.ok()?, upgrade)
}

/// Lets the server use a share of a TrueNAS that is connected here. None: it is of another one.
async fn allow(a: &Around, s: &crate::core::ubuntu::Share, say: &(impl Fn(Told) + Send + Sync)) -> Option<Result<(), String>> {
    let nas = a.nas.as_ref()?;
    say(Told::Step("Asking the TrueNAS to let it in…".into()));
    Some(nas.allow(&s.path, a.target.split('@').nth(1).unwrap_or_default(), !s.read_only).await)
}

/// The shares and drives alone.
async fn shares(a: &Around) -> Result<Report, String> {
    read_report(&root_steps(a, watch_script(), &|_| {}).await?).ok_or("The server gave an answer that Crawlspace does not understand.".into())
}

/// How long a server may take to begin with something.
const PATIENCE: Duration = Duration::from_secs(45);

/// Turns the machine off and on by Proxmox, and closes the folders of shares that are not there. A clean end is tried first.
async fn force_restart(a: &Around, say: &(impl Fn(Told) + Send + Sync)) -> Result<(), String> {
    let m = a.machine.as_ref().ok_or("This server is not a machine on Proxmox, so turn it off and on yourself.")?;
    let failed = |e: Error| {
        log::warn!("force restart: {e}");
        format!("Proxmox could not restart it. {}", e.for_people())
    };
    say(Told::Step("Restarting: asking it to shut down, for a minute at most…".into()));
    if let Err(e) = m.client.ask(Method::POST, &m.node, &m.path("status/shutdown"), &[("timeout", "60".into()), ("forceStop", "1".into())], 300).await {
        log::info!("shutdown before a restart: {e}");
        m.client.act(&m.node, m.vmid, Action::ForceStop).await.map_err(failed)?;
    }
    say(Told::Step("Restarting: turning it on…".into()));
    m.client.act(&m.node, m.vmid, Action::Start).await.map_err(failed)?;
    say(Told::Step("Restarting: waiting until it takes SSH…".into()));
    let start = tokio::time::Instant::now();
    loop {
        match root_steps(a, after_restart_script(), &|_| {}).await {
            Ok(_) => return Ok(()),
            Err(why) if start.elapsed() > Duration::from_secs(5 * 60) => return Err(format!("It was turned off and on, and does not take SSH after five minutes. {why} Open Console shows what it does.")),
            Err(_) => tokio::time::sleep(Duration::from_secs(3)).await,
        }
    }
}

/// Runs a script as root and gives back what it prints.
async fn root(a: &Around, script: String) -> Result<String, String> {
    result(a, talk(&a.ssh, ssh::run_args(&a.target, "sudo -n bash -s"), guarded(a, script)).await?)
}

/// The same for one that has a limit for each of its steps, and says which one it is at.
async fn root_steps(a: &Around, script: String, step: &(impl Fn(&str) + Send + Sync)) -> Result<String, String> {
    result(a, talk_steps(&a.ssh, ssh::run_args(&a.target, "sudo -n bash -s"), guarded(a, script), Duration::from_secs(900), step).await?)
}

fn guarded(a: &Around, script: String) -> String {
    format!("{}{script}", a.guard.get().map(String::as_str).unwrap_or_default())
}

fn result(a: &Around, said: crate::net::create::Said) -> Result<String, String> {
    if said.code == Some(0) {
        return Ok(said.output);
    }
    log::warn!("{}: {:?} {}", a.target, said.code, said.messages);
    // (a script can also be told "Permission denied", by a share)
    let by_ssh = matches!(said.code, Some(255) | None);
    Err(match ssh::key_state(said.code, &said.messages) {
        KeyState::NotThere if by_ssh => "The key of this PC is not on this server yet. Press Put Key on Server.".into(),
        KeyState::HostChanged if by_ssh => "Another server answers at this address now. If you installed it again, Open SSH shows how to forget the old one.".into(),
        _ if said.code == Some(1) && said.messages.contains("sudo") && said.messages.contains("password") => "sudo asks for a password on this server. Press Set Up Sudo.".into(),
        _ => why_with(said.code, &said.output),
    })
}

async fn check(a: &Around) -> Result<Report, String> {
    let look = || async { read_report(&root(a, check_script(&a.setup.packages)).await?).ok_or("The server gave an answer that Crawlspace does not understand.".to_string()) };
    let mut r = look().await?;
    // (an upgrade turned them off, also one before this version of Crawlspace. One that had nothing
    // for the new release may have it by now)
    if !r.upgrading && r.from.iter().any(|s| s.by_upgrade) && !turn_back(a).await.is_empty() {
        r = look().await?;
    }
    if let Some(m) = &a.machine {
        // (one that can't be removed now goes next time)
        if let Err(e) = m.tidy(chrono::Utc::now().timestamp()).await {
            log::info!("{}: old snapshots: {e}", a.target);
        }
    }
    Ok(r)
}

/// Turns the sources that an upgrade turned off on again, and gives back which ones that worked for.
async fn turn_back(a: &Around) -> Vec<String> {
    match root(a, back_script()).await {
        Ok(said) => said.lines().filter_map(|l| l.strip_prefix("back=")).map(str::to_string).inspect(|s| log::info!("{}: {s} is on again", a.target)).collect(),
        Err(why) => {
            log::warn!("{}: sources: {why}", a.target);
            vec![]
        }
    }
}

async fn restart(a: &Around, say: &(impl Fn(Told) + Send + Sync), minutes: u64) -> Result<(), String> {
    say(Told::Step(Job::Restart.busy()));
    let started = || talk(&a.ssh, ssh::run_args(&a.target, "cat /proc/sys/kernel/random/boot_id"), String::new());
    let before = started().await?;
    if before.code != Some(0) {
        return Err(why(before.code).into());
    }
    root(a, "systemd-run -q --on-active=1 systemctl reboot </dev/null\n".into()).await?;
    for _ in 0..minutes * 12 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let now = started().await?;
        if now.code == Some(0) && now.output != before.output {
            return Ok(());
        }
    }
    Err(format!("The server did not come back within {minutes} minutes. Open Console shows what it does."))
}

/// To the next release: a snapshot, all updates, Ubuntu's own upgrade, and a restart.
async fn upgrade(a: &Around, to: &str, say: &(impl Fn(Told) + Send + Sync)) -> Result<(), String> {
    let state = || async { read_upgrade(&root(a, UPGRADE_STATE.into()).await?).ok_or("The server gave an answer that Crawlspace does not understand.".to_string()) };
    let mut before = state().await?;
    // (one that runs already is only followed)
    if to.is_empty() && !before.running {
        // (it was only to be followed, and just ended)
        return Ok(());
    }
    if before.running {
        if !before.was.is_empty() {
            before.release = before.was.clone();
        }
    } else {
        if let (Some(m), true) = (&a.machine, a.snapshot) {
            say(Told::Step("Taking a snapshot…".into()));
            m.snapshot(true).await?;
        }
        say(Told::Step(Job::Update.busy()));
        follow(a, update_script(true, false), say).await?;
        before = state().await?;
        if before.restart {
            restart(a, say, 10).await?;
        }
        root(a, upgrade_script()).await?;
    }
    say(Told::Step(Job::Upgrade(to.into()).busy()));
    let start = tokio::time::Instant::now();
    let mut heard = start;
    let end = loop {
        tokio::time::sleep(LOOK).await;
        // (SSH and sudo are replaced on the way, so both may fail for a while)
        match state().await {
            Ok(u) if !u.running => break u,
            Ok(_) => {
                heard = tokio::time::Instant::now();
                if let Some(p) = progress(a, true).await {
                    say(Told::Progress(p));
                }
            }
            Err(why) if heard.elapsed() > Duration::from_secs(20 * 60) => return Err(format!("The server has not answered for 20 minutes during the upgrade. {why} Open Console shows what it does.")),
            Err(_) => {}
        }
        if start.elapsed() > Duration::from_secs(4 * 3600) {
            return Err("The upgrade has run for four hours. It goes on, so look at it with Open Console.".into());
        }
    };
    if end.code == Some(0) && end.release != before.release {
        say(Told::Step("Turning sources on again…".into()));
        if !turn_back(a).await.is_empty() {
            // (so that their programs are the ones for the new release)
            say(Told::Step(Job::Update.busy()));
            if let Err(why) = follow(a, update_script(false, true), say).await {
                log::warn!("{}: updates after the upgrade: {why}", a.target);
            }
            // (programs that the upgrade took away because their source was off)
            say(Told::Step("Installing again what the upgrade removed…".into()));
            if let Err(why) = root(a, apps::lost_script()).await {
                log::warn!("{}: {why}", a.target);
            }
        }
        return restart(a, say, 10).await;
    }
    log::warn!("{}: upgrade ended with {:?} at {}", a.target, end.code, end.release);
    let why = end.reason();
    Err(if end.release == before.release {
        format!("The upgrade stopped, and the server is still on {}. {why}", end.release)
    } else {
        format!("The upgrade stopped halfway. Go back to the snapshot in Proxmox, or finish it by SSH with sudo apt --fix-broken install. {why}")
    })
}

impl Machine {
    fn path(&self, end: &str) -> String {
        format!("qemu/{}/{end}", self.vmid)
    }

    async fn snapshot(&self, upgrade: bool) -> Result<(), String> {
        let can: serde_json::Value = self.client.ask_now(&self.node, &self.path("feature?feature=snapshot")).await.map_err(proxmox)?;
        if !matches!(&can["hasFeature"], v if v.as_u64() == Some(1) || v.as_str() == Some("1") || v.as_bool() == Some(true)) {
            return Err("Proxmox can't take a snapshot of this machine, because its storage or disk format has none. Turn off Take a Snapshot Before Updates to update without one.".into());
        }
        let name = format!("{}{}", if upgrade { UPGRADES } else { OURS }, chrono::Local::now().format("%Y%m%d-%H%M%S"));
        let form = [("snapname", name), ("description", if upgrade { "Before the upgrade to a new release by Crawlspace, which removes it after 30 days" } else { "Before updates by Crawlspace, which removes it after 7 days" }.to_string())];
        self.client.ask(Method::POST, &self.node, &self.path("snapshot"), &form, 900).await.map_err(proxmox)
    }

    /// Removes the app's own snapshots that are old enough.
    async fn tidy(&self, now: i64) -> Result<(), Error> {
        let all: Vec<serde_json::Value> = self.client.ask_now(&self.node, &self.path("snapshot")).await?;
        for s in all {
            let (Some(name), Some(at)) = (s["name"].as_str(), s["snaptime"].as_i64()) else { continue };
            let kept = if name.starts_with(UPGRADES) { KEPT_UPGRADE } else { KEPT };
            if name.starts_with(OURS) && now - at > kept {
                self.client.ask(Method::DELETE, &self.node, &self.path(&format!("snapshot/{name}")), &[], 900).await?;
            }
        }
        Ok(())
    }
}

fn proxmox(e: Error) -> String {
    match e {
        Error::NotAllowed => "The token may not take snapshots yet. Settings > Connections says what to do. Nothing was installed.".into(),
        e => {
            log::warn!("snapshot: {e}");
            format!("No snapshot, so nothing was installed. {}", e.for_people())
        }
    }
}

/// The demo: a server with something to do, and one with less.
pub fn demo(target: &str, setup: &Setup) -> Report {
    let mut r = Report { system: "Ubuntu 26.04 LTS".into(), ubuntu: true, updates: Some(23), security: 4, zone: setup.time_zone.clone(), agent: true, virtual_machine: true, nfs: true, auto: true, ..Default::default() };
    if target.contains("media") {
        r.fstab = "UUID=1 / ext4 defaults 0 1\n192.168.1.9:/volume1/video /mnt/old-nas nfs defaults 0 0\n".into();
        for name in ["videos", "audio"] {
            let share = Share { server: "truenas.home.arpa".into(), path: format!("/mnt/tank/{name}"), name: name.into(), read_only: false };
            r.fstab = add(&r.fstab, &share).unwrap_or_default();
        }
        r.mounts = mounts(&r.fstab);
        for (m, s) in r.mounts.iter_mut().zip([MountState::NoAnswer, MountState::Mounted, MountState::NotMounted]) {
            m.state = s;
        }
        (r.auto, r.unused) = (false, 30 << 30);
        (r.system, r.next) = ("Ubuntu 24.04.3 LTS".into(), "26.04.1 LTS".into());
        r.from = vec![
            Source { id: "a1".into(), site: "download.docker.com/linux/ubuntu".into(), suites: "noble".into(), on: true, by_upgrade: false },
            Source { id: "a2".into(), site: "packages.example.com/apt".into(), suites: "noble".into(), on: false, by_upgrade: false },
        ];
        r.sources = vec!["download.docker.com/linux/ubuntu".into()];
        r.apps = Some(made_up_apps());
        r.drives = vec![Space { name: "/".into(), used: 24 << 30, total: 60 << 30 }];
    } else {
        (r.updates, r.security, r.restart) = (Some(0), 0, target.contains("web"));
        let kuma = App { id: "uptime-kuma".into(), about: "louislam/uptime-kuma:2".into(), group: String::new(), ports: vec![3001], ..made_up_apps().remove(2) };
        r.apps = Some(if target.contains("web") { vec![kuma] } else { vec![] });
        r.drives = vec![Space { name: "/".into(), used: if target.contains("web") { 29 << 30 } else { 9 << 30 }, total: 32 << 30 }];
    }
    r
}

fn made_up_apps() -> Vec<App> {
    let app = |kind, id: &str, about: &str, state| App { kind, id: id.into(), about: about.into(), state, boot: true, why: String::new(), group: String::new(), vanishes: false, sick: false, ports: vec![] };
    vec![
        App { ports: vec![8096], ..app(Kind::Service, "jellyfin.service", "Jellyfin Media Server", apps::State::On) },
        App { group: "photos".into(), ..app(Kind::Container, "photos-database", "postgres:17", apps::State::On) },
        App { group: "photos".into(), ports: vec![8080], ..app(Kind::Container, "photos-web", "example/photos:2", apps::State::On) },
        App { why: "The port 8989 is in use".into(), ..app(Kind::Service, "sonarr.service", "Sonarr Daemon", apps::State::Failed) },
        App { boot: false, ..app(Kind::Container, "speedtest", "example/speedtest", apps::State::Off) },
    ]
}

/// The demo: how far a job is after a while.
pub fn made_up_progress(job: &Job) -> Option<Progress> {
    matches!(job, Job::Update | Job::Upgrade(_)).then(|| Progress {
        step: "Installing 23 packages, 45% done. Now openssh-server".into(),
        lines: "Unpacking openssh-server (1:9.6p1-3ubuntu13.14) over (1:9.6p1-3ubuntu13.13) ...\nSetting up curl (8.5.0-2ubuntu10.7) ...\nSetting up openssh-server (1:9.6p1-3ubuntu13.14) ...".into(),
    })
}

fn made_up_work(upgrade: bool) -> Work {
    let end = chrono::Utc::now().timestamp();
    let two = |a: &str, b: &str| (a.to_string(), b.to_string());
    Work {
        upgrade,
        was: if upgrade { "24.04".into() } else { String::new() },
        start: end - if upgrade { 1860 } else { 130 },
        end,
        changed: [("curl", "8.5.0-2ubuntu10.6", "8.5.0-2ubuntu10.7"), ("openssh-server", "1:9.6p1-3ubuntu13.13", "1:9.6p1-3ubuntu13.14")].iter().map(|(n, a, b)| (n.to_string(), a.to_string(), b.to_string())).collect(),
        new: vec![two("linux-image-6.8.0-91-generic", "6.8.0-91.92")],
        gone: if upgrade { vec![two("python3.12", "3.12.3-1ubuntu0.8")] } else { vec![] },
        kept: if upgrade { vec!["/etc/ssh/sshd_config".into()] } else { vec![] },
        ..Default::default()
    }
}

/// The demo: what the job would leave behind.
pub fn made_up(r: &mut Report, job: &Job, setup: &Setup) {
    match job {
        Job::Check => {}
        Job::Update => {
            (r.updates, r.security, r.restart) = (Some(0), 0, true);
            r.last = Some(made_up_work(false));
        }
        Job::TurnOn(id, _) => r.from.iter_mut().filter(|s| s.id == *id).for_each(|s| s.on = true),
        Job::Restart | Job::ForceRestart => r.restart = false,
        Job::App(kind, id, power) => r.apps.iter_mut().flatten().filter(|a| a.kind == *kind && a.id == *id).for_each(|a| {
            a.state = if *power == Power::Stop { apps::State::Off } else { apps::State::On };
        }),
        Job::AppBoot(kind, id, on) => r.apps.iter_mut().flatten().filter(|a| a.kind == *kind && a.id == *id).for_each(|a| a.boot = *on),
        Job::AppUpdate(_) | Job::GrowDisk(_) => {}
        Job::Upgrade(to) => {
            (r.system, r.updates, r.security, r.restart) = (format!("Ubuntu {to}"), Some(0), 0, false);
            r.next.clear();
            r.last = Some(made_up_work(true));
            r.from.iter_mut().filter(|s| s.on).for_each(|s| s.suites = "resolute".into());
        }
        Job::Apply(Difference::GuestAgent) => r.agent = true,
        Job::Apply(Difference::NfsSupport) => r.nfs = true,
        Job::Apply(Difference::SecurityUpdates) => r.auto = true,
        Job::Apply(Difference::TimeZone(_)) => r.zone = setup.time_zone.clone(),
        Job::Apply(Difference::Packages(_)) => r.missing.clear(),
        Job::Apply(Difference::DiskSpace(_)) => r.unused = 0,
        Job::Mount(t) => r.mounts.iter_mut().filter(|m| m.target == *t).for_each(|m| m.state = MountState::Mounted),
        Job::Add(_) | Job::Remove(_) | Job::ForceRemove(_) | Job::Replace(..) | Job::PutBack(..) => {
            let new = match job {
                Job::Add(s) => add(&r.fstab, s).ok(),
                Job::Remove(t) | Job::ForceRemove(t) => remove(&r.fstab, t),
                Job::PutBack(_, lines) => Some(put_back(&r.fstab, lines)),
                Job::Replace(t, s, _) => replace(&r.fstab, t, s),
                _ => None,
            };
            let before = std::mem::take(&mut r.mounts);
            r.fstab = new.unwrap_or(std::mem::take(&mut r.fstab));
            r.mounts = mounts(&r.fstab);
            for m in &mut r.mounts {
                m.state = if matches!(job, Job::Replace(t, ..) if *t == m.target) { MountState::Mounted } else { before.iter().find(|b| b.target == m.target).map_or(MountState::Mounted, |b| b.state) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::create::Said;
    use crate::net::proxmox::tests::server;
    use base64::Engine;
    use std::sync::Mutex;

    /// Answers a check with a report, and everything else with `code`.
    #[derive(Default)]
    struct Shell {
        code: i32,
        ran: Mutex<Vec<String>>,
    }

    impl Ssh for Shell {
        fn run(&self, _: &[String], input: &str) -> std::io::Result<Said> {
            if input.is_empty() {
                return Ok(Said { code: Some(0), messages: String::new(), output: String::new() });
            }
            self.ran.lock().unwrap().push(input.into());
            let check = input.contains("PRETTY_NAME") || input == watch_script();
            let fstab = base64::engine::general_purpose::STANDARD.encode("a:/b /mnt/b nfs ro 0 0\n");
            Ok(Said { code: Some(if check { 0 } else { self.code }), messages: String::new(), output: if check { format!("id=ubuntu\nupdates=2\nfstab={fstab}\nmount=on /mnt/b\nend=1\n") } else { String::new() } })
        }
        fn known(&self, _: &str) -> bool {
            true
        }
        fn forget(&self, _: &str) {}
    }

    async fn proxmox(can: u8, asked: Arc<Mutex<Vec<String>>>) -> Machine {
        let client = server(move |line, _| {
            if !line.contains("/tasks/") {
                asked.lock().unwrap().push(line.into());
            }
            let data = match line {
                l if l.contains("/tasks/") => r#"{"status":"stopped","exitstatus":"OK"}"#.to_string(),
                "GET /nodes/pve/qemu/104/config" => r#"{"name":"x","net0":"virtio=BC:24:11:00:00:01,bridge=vmbr0"}"#.to_string(),
                l if l.contains("feature") => format!(r#"{{"hasFeature":{can}}}"#),
                l if l.starts_with("GET") => format!(r#"[{{"name":"crawlspace-1","snaptime":5}},{{"name":"mine","snaptime":5}},{{"name":"crawlspace-2","snaptime":{}}},{{"name":"current"}}]"#, chrono::Utc::now().timestamp()),
                _ => r#""UPID:pve:1:2:3:x:104:y:""#.into(),
            };
            (200, format!(r#"{{"data":{data}}}"#))
        })
        .await;
        Machine { client: Arc::new(client), node: "pve".into(), vmid: 104 }
    }

    fn around(shell: &Arc<Shell>, machine: Option<Machine>) -> Around {
        Around { target: "alex@x".into(), setup: Setup::default(), fstab: "a:/b /mnt/b nfs ro 0 0\n".into(), machine, snapshot: true, mounted: vec![], nas: None, ssh: shell.clone(), guard: Default::default() }
    }

    #[tokio::test]
    async fn a_snapshot_comes_before_the_updates() {
        let (shell, asked) = (Arc::new(Shell::default()), Arc::<Mutex<Vec<String>>>::default());
        let a = around(&shell, Some(proxmox(1, asked.clone()).await));
        let (done, report) = run(Job::Update, &a, |_| {}).await;
        assert_eq!((done, report.unwrap().updates), (Ok(()), Some(2)));
        // and only the app's own old one goes
        assert_eq!(
            *asked.lock().unwrap(),
            ["GET /nodes/pve/qemu/104/config", "GET /nodes/pve/qemu/104/feature?feature=snapshot", "POST /nodes/pve/qemu/104/snapshot", "GET /nodes/pve/qemu/104/snapshot", "DELETE /nodes/pve/qemu/104/snapshot/crawlspace-1"]
        );
        // each script ends at once on a server with another network card
        assert!(shell.ran.lock().unwrap().iter().all(|s| s.starts_with("grep -qixF -e BC:24:11:00:00:01 /sys/class/net/*/address || exit 90\n")));
        assert!(shell.ran.lock().unwrap()[0].contains("upgrade"));
    }

    #[tokio::test]
    async fn no_updates_without_the_snapshot() {
        let (shell, asked) = (Arc::new(Shell::default()), Arc::default());
        let a = around(&shell, Some(proxmox(0, asked).await));
        assert!(run(Job::Update, &a, |_| {}).await.0.unwrap_err().contains("can't take a snapshot"));
        assert!(shell.ran.lock().unwrap().iter().all(|s| s.contains("PRETTY_NAME")));
    }

    #[tokio::test]
    async fn failures_say_what_to_do() {
        let shell = Arc::new(Shell { code: 32, ..Default::default() });
        let share = Share { server: "nas".into(), path: "/mnt/x".into(), name: "x".into(), read_only: false };
        let (done, report) = run(Job::Add(share), &around(&shell, None), |_| {}).await;
        assert!(done.unwrap_err().contains("did not give this share") && report.is_some());
        // what is no share is never removed
        let shell = Arc::new(Shell::default());
        assert!(run(Job::Remove("/".into()), &around(&shell, None), |_| {}).await.0.is_err());
        assert_eq!(shell.ran.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_server_that_hangs_can_be_turned_off_and_on() {
        let (shell, asked) = (Arc::new(Shell::default()), Arc::<Mutex<Vec<String>>>::default());
        let a = around(&shell, Some(proxmox(1, asked.clone()).await));
        let (done, report) = run(Job::ForceRestart, &a, |_| {}).await;
        assert!(done.is_ok() && report.is_some(), "{done:?}");
        assert_eq!(asked.lock().unwrap()[..3], ["GET /nodes/pve/qemu/104/config", "POST /nodes/pve/qemu/104/status/shutdown", "POST /nodes/pve/qemu/104/status/start"]);
        // nobody can save in the folder of a share that did not come back
        assert!(shell.ran.lock().unwrap()[0].contains(&after_restart_script()));

        // one that takes the connection and says nothing more
        struct Stuck;
        impl Ssh for Stuck {
            fn run(&self, _: &[String], _: &str) -> std::io::Result<Said> {
                Ok(Said { code: None, messages: String::new(), output: String::new() })
            }
            fn known(&self, _: &str) -> bool {
                true
            }
            fn forget(&self, _: &str) {}
        }
        let a = Around { ssh: Arc::new(Stuck), ..around(&shell, None) };
        assert!(matches!(run(Job::Remove("/mnt/b".into()), &a, |_| {}).await, (Err(w), None) if w == why(None)));
    }

    #[tokio::test]
    async fn a_job_on_an_app_only_looks_at_the_apps() {
        struct Apps(Mutex<Vec<String>>, i32);
        impl Ssh for Apps {
            fn run(&self, _: &[String], input: &str) -> std::io::Result<Said> {
                self.0.lock().unwrap().push(input.lines().next().unwrap_or_default().into());
                let list = input.starts_with("python3 -I - list ");
                let output = if list { "app={\"kind\":\"service\",\"id\":\"x.service\",\"about\":\"X\",\"state\":\"failed\",\"boot\":true,\"why\":\"\"}\napps=1\n".into() } else { String::new() };
                Ok(Said { code: Some(if list { 0 } else { self.1 }), messages: String::new(), output })
            }
            fn known(&self, _: &str) -> bool {
                true
            }
            fn forget(&self, _: &str) {}
        }
        for (code, good) in [(0, true), (50, false)] {
            let shell = Arc::new(Apps(Mutex::default(), code));
            let a = Around { ssh: shell.clone(), ..around(&Arc::default(), None) };
            let (done, report) = run(Job::App(Kind::Service, "x.service".into(), Power::Start), &a, |_| {}).await;
            // (what it looks like now is told also when it failed)
            assert_eq!((done.is_ok(), report.unwrap().apps.unwrap().len()), (good, 1));
            assert_eq!(*shell.0.lock().unwrap(), ["python3 -I - start service 'x.service' <<'CRAWLSPACE'", "python3 -I - list <<'CRAWLSPACE'"]);
        }
    }

    /// A server on its way to the next release, by the scripts that it gets.
    struct Upgrading {
        end: &'static str,
        /// There is one that the upgrade turned off.
        sources: Mutex<bool>,
        asked: Mutex<u32>,
        boots: Mutex<u32>,
        ran: Mutex<Vec<&'static str>>,
    }

    impl Ssh for Upgrading {
        fn run(&self, args: &[String], input: &str) -> std::io::Result<Said> {
            let said = |code, output: String| Ok(Said { code: Some(code), messages: String::new(), output });
            let step = |s| self.ran.lock().unwrap().push(s);
            if args.iter().any(|a| a.contains("boot_id")) {
                return said(0, self.boots.lock().unwrap().to_string());
            }
            if input.contains("PRETTY_NAME") {
                let fstab = base64::engine::general_purpose::STANDARD.encode("a:/b /mnt/b nfs ro 0 0\n");
                return said(0, format!("id=ubuntu\nupdates=0\nfstab={fstab}\nmount=off /mnt/b\nend=1\n"));
            }
            if input == UPGRADE_STATE {
                let mut n = self.asked.lock().unwrap();
                *n += 1;
                return match *n {
                    1 | 2 => said(0, format!("release=24.04\nstate=gone\n{}error=\nend=1\n", if *n == 2 { "restart=1\n" } else { "" })),
                    3 => said(0, "release=24.04\nstate=on\nerror=\nend=1\n".into()),
                    // (sshd restarts)
                    4 => said(255, String::new()),
                    _ => said(0, self.end.into()),
                };
            }
            if input == back_script() {
                step("sources");
                return said(0, if std::mem::take(&mut *self.sources.lock().unwrap()) { "back=x.example/deb\n".into() } else { String::new() });
            }
            if input == update_script(false, true) {
                step("their updates");
            }
            if input.contains("systemctl reboot") {
                step("restart");
                *self.boots.lock().unwrap() += 1;
            } else if input == upgrade_script() {
                step("upgrade");
            } else if input.contains("dist-upgrade; }") {
                step("updates");
            }
            said(0, String::new())
        }
        fn known(&self, _: &str) -> bool {
            true
        }
        fn forget(&self, _: &str) {}
    }

    async fn upgraded(end: &'static str) -> (String, Vec<&'static str>) {
        upgraded_from(end, false).await
    }

    async fn upgraded_from(end: &'static str, sources: bool) -> (String, Vec<&'static str>) {
        let shell = Arc::new(Upgrading { end, sources: Mutex::new(sources), asked: Mutex::new(0), boots: Mutex::new(0), ran: Mutex::default() });
        let a = Around { target: "alex@x".into(), setup: Setup::default(), fstab: String::new(), machine: None, snapshot: true, mounted: vec!["/mnt/b".into()], nas: None, ssh: shell.clone(), guard: Default::default() };
        let (done, _) = run(Job::Upgrade("26.04.1 LTS".into()), &a, |_| {}).await;
        let ran = shell.ran.lock().unwrap().clone();
        (done.err().unwrap_or_default(), ran)
    }

    #[tokio::test(start_paused = true)]
    async fn upgrades_to_the_next_release() {
        let (why, ran) = upgraded("release=26.04\nstate=0\nerror=\nend=1\n").await;
        assert_eq!(ran, ["updates", "restart", "upgrade", "sources", "restart"]);
        assert_eq!(why, "The upgrade is done, but /mnt/b did not come back. Press Mount below.");
        let (_, ran) = upgraded_from("release=26.04\nstate=0\nerror=\nend=1\n", true).await;
        assert_eq!(ran, ["updates", "restart", "upgrade", "sources", "their updates", "restart"]);
        let (why, ran) = upgraded("release=24.04\nstate=1\nerror=2026-12-31 10:00:00,1 ERROR Not enough free disk space\nend=1\n").await;
        assert_eq!((why.as_str(), ran.len()), ("The upgrade stopped, and the server is still on 24.04. Ubuntu says: Not enough free disk space.", 3));
        let (why, _) = upgraded("release=26.04\nstate=1\nerror=\nend=1\n").await;
        assert!(why.starts_with("The upgrade stopped halfway. Go back to the snapshot"), "{why}");
    }
}
