//! Makes a virtual machine, step by step: Proxmox makes and starts it, and over SSH it gets the
//! standard setup. After a failure the same `Making` goes on where it stopped.

use crate::core::create::{image_file, image_url, ranges, setup_script, Plan, Step, System, NO_PACKAGES, RESTART, WRONG_MACHINE};
use crate::core::ubuntu::{add, fstab_script, why, Change, Share};
use crate::core::{ssh, starter};
use crate::net::nas::Nas;
use crate::net::proxmox::{Client, Error};
use crate::net::unifi::{Fault, How, Reservation, Unifi};
use reqwest::Method;
use std::sync::Arc;
use std::time::Duration;

/// How ssh ended and what it said.
pub struct Said {
    /// None when it was stopped.
    pub code: Option<i32>,
    pub messages: String,
    pub output: String,
}

/// Windows' ssh. A test puts something else here.
pub trait Ssh: Send + Sync {
    /// Runs ssh with this on its standard input, and waits for its end.
    fn run(&self, args: &[String], input: &str) -> std::io::Result<Said>;
    /// The same, and gives on each line as it comes. Ends ssh after `limit`: that has no code then.
    fn follow(&self, args: &[String], input: &str, _limit: Duration, line: &mut dyn FnMut(&str)) -> std::io::Result<Said> {
        let said = self.run(args, input)?;
        said.output.lines().for_each(line);
        Ok(said)
    }
    /// Forgets the key of the server that had this name before.
    fn forget(&self, name: &str);
    /// Whether DNS knows the name, asked anew.
    fn known(&self, name: &str) -> bool;
}

/// A machine that is being made.
#[derive(Debug, Clone, PartialEq)]
pub struct Making {
    pub plan: Plan,
    /// Where a downloaded image goes, and the address of the Proxmox server.
    pub image_storage: String,
    pub server: String,
    /// The file of the key that may set affinity.
    pub affinity_key: String,
    /// Why the app could not add it to UniFi, so that the user has to do it.
    pub by_hand: Option<String>,
    /// Why it runs on all processors although some were picked. It is finished without that.
    pub no_affinity: Option<String>,
    /// The shares that are not mounted, and why. It is finished without them.
    pub no_shares: Vec<String>,
    /// Why the app is not installed. It is finished without it.
    pub no_app: Option<String>,
    /// Its number, once it exists.
    pub vmid: Option<u32>,
    /// How many of its steps are done.
    pub done: usize,
    /// Why it stopped, for the user.
    pub failed: Option<String>,
}

impl Making {
    pub fn finished(&self) -> bool {
        self.done == self.plan.steps().len()
    }

    pub fn running(&self) -> bool {
        !self.finished() && self.failed.is_none()
    }
}

/// Carries out the steps that are left, and reports after each change.
pub async fn make(mut m: Making, client: Arc<Client>, shell: Arc<dyn Ssh>, unifi: Option<Arc<Unifi>>, nas: Vec<Arc<Nas>>, report: impl Fn(Making)) {
    m.failed = None;
    report(m.clone());
    let steps = m.plan.steps();
    // nothing of ours can be there before the machine is started
    if m.plan.is_ubuntu() && steps[m.done] <= Step::Start && known(&shell, &m.plan.dns).await && answers(&m.plan.dns).await {
        m.failed = Some(format!("Something at {} answers already. Give this machine another name.", m.plan.dns));
        return report(m);
    }
    while m.done < steps.len() {
        let step = steps[m.done];
        match run(&mut m, step, &client, &shell, unifi.as_deref(), &nas).await {
            Ok(()) => m.done += 1,
            Err(why) => {
                m.failed = Some(why);
                return report(m);
            }
        }
        report(m.clone());
    }
}

async fn known(shell: &Arc<dyn Ssh>, name: &str) -> bool {
    let (s, name) = (shell.clone(), name.to_string());
    tokio::task::spawn_blocking(move || s.known(&name)).await.unwrap_or(false)
}

async fn answers(name: &str) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect((name, 22))).await, Ok(Ok(_)))
}

fn told(step: Step, e: Error) -> String {
    log::warn!("new machine, {step:?}: {e}");
    match (&e, step) {
        (Error::NotAllowed, _) => "The token lacks a right. Copy the command under Settings > Connections and run it on this host again, once for a whole cluster, then try again.".into(),
        (Error::Refused(_), Step::Download) => "The server could not download Ubuntu. The logs under Settings > Crawlspace say why.".into(),
        (Error::NoAnswer, _) => "The server does not answer. Check that it is on, then try again.".into(),
        _ => e.for_people().into(),
    }
}

async fn run(m: &mut Making, step: Step, client: &Client, shell: &Arc<dyn Ssh>, unifi: Option<&Unifi>, nas: &[Arc<Nas>]) -> Result<(), String> {
    let plan = m.plan.clone();
    let node = plan.node.as_str();
    let proxmox = |e: Error| told(step, e);
    let version = match &plan.system {
        System::Ubuntu(v) => v.as_str(),
        System::Iso(_) => "",
    };
    let image = format!("{}:import/{}", m.image_storage, image_file(version));
    // (before anything is made or reserved, and once more right before the machine)
    if let (Some(n), Step::Download | Step::Make) = (plan.vmid, step) {
        if !client.is_free(n).await.map_err(proxmox)? {
            return Err(format!("The VM number {n} is taken by now. Start over with another one."));
        }
    }
    match step {
        Step::Download => {
            if client.volumes(node, &m.image_storage, "import").await.map_err(proxmox)?.contains(&image) {
                return Ok(());
            }
            let form = [("content", "import".to_string()), ("filename", image_file(version)), ("url", image_url(version))];
            client.ask(Method::POST, node, &format!("storage/{}/download-url", m.image_storage), &form, 3600).await.map_err(proxmox)
        }
        Step::Reserve => {
            let r = Reservation { name: plan.name.clone(), mac: plan.mac.clone(), ip: plan.ip.parse().map_err(|_| "The IP address does not look right.")?, dns: plan.dns.clone() };
            let done = match unifi {
                Some(u) => u.reserve(&r, How::New).await,
                None => Err(Fault::Away("There is no connection to UniFi. Settings > Connections says why.".into())),
            };
            m.by_hand = None;
            match done {
                Ok(()) => Ok(()),
                Err(Fault::Taken(why) | Fault::Held(why)) => Err(why),
                Err(Fault::Away(why)) => {
                    log::warn!("UniFi: {why}");
                    m.by_hand = Some(why);
                    Ok(())
                }
            }
        }
        Step::Make => {
            let vmid = match plan.vmid {
                Some(n) => n,
                None => client.free_number().await.map_err(proxmox)?,
            };
            let config = plan.config(vmid, plan.is_ubuntu().then_some(image.as_str()));
            client.ask(Method::POST, node, "qemu", &config, 3600).await.map_err(proxmox)?;
            m.vmid = Some(vmid);
            log::info!("made machine {vmid} on {node}");
            Ok(())
        }
        Step::Size => {
            let form = [("disk", "scsi0".to_string()), ("size", format!("{}G", plan.disk_gb))];
            client.ask(Method::PUT, node, &format!("qemu/{}/resize", number(m)?), &form, 600).await.map_err(proxmox)
        }
        Step::Affinity => {
            // (a machine that runs on all processors is better than half a machine)
            m.no_affinity = set_affinity(m, shell).await.err();
            Ok(())
        }
        Step::Name => {
            for _ in 0..360 {
                if known(shell, &plan.dns).await {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(format!("DNS does not know {} yet. Reserve {} for {} and give it this name, then try again.", plan.dns, plan.ip, plan.mac))
        }
        Step::Start => client.ask(Method::POST, node, &format!("qemu/{}/status/start", number(m)?), &[], 600).await.map_err(proxmox),
        Step::Wait => {
            // it is new, so a key known for this name is of a machine that is gone
            let (s, name) = (shell.clone(), plan.dns.clone());
            let _ = tokio::task::spawn_blocking(move || s.forget(&name)).await;
            let target = target(&plan)?;
            let mut why = format!("DNS does not know {} yet. Add it there, then try again.", plan.dns);
            let (mut restarted, start) = (false, std::time::Instant::now());
            while start.elapsed() < Duration::from_secs(600) {
                if known(shell, &plan.dns).await {
                    why = format!("Nothing answers at {}. Check in your router that the name and its address belong to {}, restart the machine, and try again.", plan.dns, plan.mac);
                    if answers(&plan.dns).await {
                        // (DNS can still lead to the machine that had the name or the address before)
                        let said = talk(shell, ssh::run_args(&target, &format!("grep -qixF {} /sys/class/net/*/address || exit {WRONG_MACHINE}", plan.mac.to_lowercase())), String::new()).await?;
                        match said.code {
                            Some(0) => return Ok(()),
                            Some(WRONG_MACHINE) => why = format!("DNS sends {} to another machine. Nothing was changed on that one. Correct it in your router, then try again.", plan.dns),
                            _ => {
                                log::info!("no way in yet: {}", said.messages);
                                why = "It answers, but does not let this PC in. If your SSH key has a passphrase, the Windows key agent must hold it.".into();
                            }
                        }
                    }
                } else if plan.ip.is_empty() && !restarted && start.elapsed() > Duration::from_secs(240) {
                    // at its first start Ubuntu asks for an address before it has its own name
                    restarted = true;
                    log::info!("restarting it, so that it tells the network its name");
                    let _ = client.ask(Method::POST, node, &format!("qemu/{}/status/reboot", number(m)?), &[], 300).await;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            log::warn!("{why}");
            Err(why)
        }
        Step::Shares => {
            let target = target(&plan)?;
            m.no_shares.clear();
            for s in &plan.shares {
                // (a TrueNAS that is connected here has to let the machine in first)
                let known = nas.iter().find(|n| n.host().eq_ignore_ascii_case(&s.server));
                let not_let_in = match known {
                    Some(n) => n.allow(&s.path, &plan.dns, !s.read_only).await.err(),
                    None => None,
                };
                let mounted = mount(shell, &target, s).await;
                // (a share that was made in another way may let it read all the same)
                if let Some(why) = not_let_in.filter(|_| !s.read_only || mounted.is_err()) {
                    m.no_shares.push(format!("{}: The TrueNAS did not let this machine {} it. {why}", s.name, if s.read_only { "read" } else { "change" }));
                }
                if let Err(why) = mounted {
                    m.no_shares.push(format!("{}: {why}", s.name));
                }
            }
            if plan.app.is_none() {
                if let Err(e) = talk(shell, ssh::run_args(&target, "sudo -n bash -s"), format!("{RESTART}exit 0\n")).await {
                    log::warn!("restart after the shares: {e}");
                }
            }
            Ok(())
        }
        Step::App => {
            let Some(app) = plan.app else { return Ok(()) };
            m.no_app = match talk(shell, ssh::run_args(&target(&plan)?, "sudo -n bash -s"), starter::script(&plan, app)).await {
                Ok(said) if said.code == Some(0) => None,
                Ok(said) => {
                    log::warn!("{}: {:?} {}", app.name, said.code, said.messages.chars().take(4000).collect::<String>());
                    Some(starter::why(said.code).into())
                }
                Err(why) => Some(why),
            };
            Ok(())
        }
        Step::SetUp => {
            let said = talk(shell, ssh::run_args(&target(&plan)?, "sudo -n bash -s"), setup_script(&plan)).await?;
            if said.code == Some(0) {
                return Ok(());
            }
            let end: Vec<&str> = said.messages.lines().rev().take(12).collect();
            log::warn!("setup ended with {:?}: {}", said.code, end.into_iter().rev().collect::<Vec<_>>().join("\n"));
            Err(match said.code {
                Some(WRONG_MACHINE) => format!("Another machine answers at {}, so nothing was changed on it. Correct the name in your router.", plan.dns),
                Some(NO_PACKAGES) => "Ubuntu could not install the packages. Check their names under Settings > New Machines, and the machine’s way to the internet.".into(),
                _ => "The setup did not finish. The logs under Settings > Crawlspace say why.".into(),
            })
        }
    }
}

/// Mounts a share now and at every start.
async fn mount(shell: &Arc<dyn Ssh>, target: &str, s: &Share) -> Result<(), String> {
    let said = talk(shell, ssh::run_args(target, "cat /etc/fstab"), String::new()).await?;
    if said.code != Some(0) {
        return Err(why(said.code).into());
    }
    let new = add(&said.output, s)?;
    let done = talk(shell, ssh::run_args(target, "sudo -n bash -s"), fstab_script(&said.output, &new, Change::Add, &s.target())).await?;
    if done.code == Some(0) {
        return Ok(());
    }
    log::warn!("share {}: {:?} {}", s.name, done.code, done.messages);
    Err(why(done.code).into())
}

/// Lets the machine run only on the picked processors. That counts from its next start.
pub async fn set_affinity(m: &Making, shell: &Arc<dyn Ssh>) -> Result<(), String> {
    let args = ssh::affinity_args(&m.server, &m.affinity_key, number(m)?, &ranges(&m.plan.affinity)).ok_or("The address of this server can't be used for SSH.")?;
    let said = talk(shell, args, String::new()).await?;
    if said.code == Some(0) {
        return Ok(());
    }
    log::warn!("affinity: {:?} {}", said.code, said.messages);
    Err(match ssh::key_state(None, &said.messages) {
        ssh::KeyState::NotThere => "Proxmox does not let Crawlspace set it yet. Copy the command and run it on this server, once for a whole cluster.",
        ssh::KeyState::HostChanged => "The server has another SSH key than before. Open SSH to it once to see how to forget the old one.",
        ssh::KeyState::NoAnswer | ssh::KeyState::Works | ssh::KeyState::SudoAsks => "The server did not set it. The logs under Settings > Crawlspace say why.",
    }
    .into())
}

fn number(m: &Making) -> Result<u32, String> {
    m.vmid.ok_or_else(|| "Proxmox does not have this machine any more.".into())
}

fn target(p: &Plan) -> Result<String, String> {
    ssh::target(&p.user, &p.dns).ok_or_else(|| "The user or the DNS name can't be used for SSH.".into())
}

/// Like `talk`, for a script that says what it does in lines like "step=Mounting it".
pub(crate) async fn talk_steps(shell: &Arc<dyn Ssh>, args: Vec<String>, input: String, limit: Duration, step: &(impl Fn(&str) + Send + Sync)) -> Result<Said, String> {
    let shell = shell.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let work = tokio::task::spawn_blocking(move || shell.follow(&args, &input, limit, &mut |l| if let Some(s) = l.strip_prefix("step=") { let _ = tx.send(s.to_string()); }));
    while let Some(s) = rx.recv().await {
        step(&s);
    }
    ended(work.await)
}

pub(crate) async fn talk(shell: &Arc<dyn Ssh>, args: Vec<String>, input: String) -> Result<Said, String> {
    let shell = shell.clone();
    ended(tokio::task::spawn_blocking(move || shell.run(&args, &input)).await)
}

fn ended(r: Result<std::io::Result<Said>, tokio::task::JoinError>) -> Result<Said, String> {
    match r {
        Ok(Ok(said)) => Ok(said),
        other => {
            log::error!("ssh: {:?}", other.map(|r| r.map(|_| ())));
            Err("Windows could not start ssh. It is the optional feature called OpenSSH Client.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::create::tests::plan;
    use crate::net::proxmox::tests::server;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Shell {
        asked: Mutex<Vec<String>>,
        code: Mutex<i32>,
    }

    impl Ssh for Shell {
        fn run(&self, args: &[String], input: &str) -> std::io::Result<Said> {
            self.asked.lock().unwrap().push(format!("{} <{}", args[args.len() - 2..].join(" "), input.lines().count()));
            Ok(Said { code: Some(*self.code.lock().unwrap()), messages: "root@x: Permission denied (publickey).".into(), output: String::new() })
        }
        fn forget(&self, address: &str) {
            self.asked.lock().unwrap().push(format!("forget {address}"));
        }
        fn known(&self, name: &str) -> bool {
            name.ends_with(".home.arpa")
        }
    }

    fn making() -> Making {
        Making { plan: plan(), image_storage: "local".into(), server: "pve1.home.arpa:8006".into(), affinity_key: "key".into(), by_hand: None, no_affinity: None, no_shares: vec![], no_app: None, vmid: None, done: 0, failed: None }
    }

    type Asked = Arc<Mutex<Vec<String>>>;

    async fn proxmox(asked: Asked, images: &'static str) -> Arc<Client> {
        Arc::new(
            server(move |line, text| {
                let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
                if !line.contains("/tasks/") {
                    asked.lock().unwrap().push(format!("{line} {body}").trim().to_string());
                }
                let data = match line {
                    l if l.contains("/tasks/") => r#"{"status":"stopped","exitstatus":"OK"}"#,
                    l if l.contains("content=import") => images,
                    "GET /cluster/nextid" => r#""104""#,
                    _ => r#""UPID:pve:1:2:3:x:104:y:""#,
                };
                (200, format!(r#"{{"data":{data}}}"#))
            })
            .await,
        )
    }

    /// Does one step, as `make` would.
    async fn step(m: &mut Making, s: Step, c: &Client, shell: &Arc<Shell>) -> Result<(), String> {
        let shell: Arc<dyn Ssh> = shell.clone();
        run(m, s, c, &shell, None, &[]).await
    }

    #[tokio::test]
    async fn proxmox_is_asked_in_the_right_order() {
        let asked = Asked::default();
        let c = proxmox(asked.clone(), "[]").await;
        let shell = Arc::new(Shell::default());
        let mut m = making();
        for s in [Step::Download, Step::Make, Step::Size, Step::Affinity, Step::Name, Step::Start, Step::SetUp] {
            assert_eq!(step(&mut m, s, &c, &shell).await, Ok(()));
        }
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0], "GET /nodes/pve/storage/local/content?content=import");
        assert_eq!(asked[1], "POST /nodes/pve/storage/local/download-url content=import&filename=crawlspace-ubuntu-26.04.qcow2&url=https%3A%2F%2Fcloud-images.ubuntu.com%2Freleases%2F26.04%2Frelease%2Fubuntu-26.04-server-cloudimg-amd64.img");
        assert_eq!(asked[2], "GET /cluster/nextid");
        assert!(asked[3].starts_with("POST /nodes/pve/qemu vmid=104&name=photo-server&") && asked[3].contains("&sshkeys=ssh-ed25519%2520AAAA%252B%252F%253D%2520crawlspace"), "{}", asked[3]);
        assert_eq!(asked[4], "PUT /nodes/pve/qemu/104/resize disk=scsi0&size=60G");
        assert_eq!(asked[5], "POST /nodes/pve/qemu/104/status/start");
        let ssh = shell.asked.lock().unwrap();
        assert_eq!(ssh[0], "root@pve1.home.arpa affinity 104 4-7 <0");
        assert!(ssh[1].starts_with("alex@photo-server.home.arpa sudo -n bash -s <1"));
    }

    #[tokio::test]
    async fn an_image_that_is_there_is_not_downloaded_again() {
        let asked = Asked::default();
        let c = proxmox(asked.clone(), r#"[{"volid":"local:import/crawlspace-ubuntu-26.04.qcow2"}]"#).await;
        assert_eq!(step(&mut making(), Step::Download, &c, &Arc::default()).await, Ok(()));
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_failure_stops_it_and_it_goes_on_from_there() {
        let asked = Asked::default();
        let c = proxmox(asked.clone(), "[]").await;
        let shell = Arc::new(Shell::default());
        let mut m = making();
        assert_eq!(step(&mut m, Step::Make, &c, &shell).await, Ok(()));
        *shell.code.lock().unwrap() = 1;
        m.done = m.plan.steps().iter().position(|s| *s == Step::SetUp).unwrap();
        let last = Mutex::new(m.clone());
        make(m, c.clone(), shell.clone(), None, vec![], |m| *last.lock().unwrap() = m).await;
        let m = last.lock().unwrap().clone();
        assert!(m.failed.as_ref().unwrap().contains("did not finish") && !m.finished());
        *shell.code.lock().unwrap() = 0;
        make(m, c, shell, None, vec![], |m| *last.lock().unwrap() = m).await;
        assert!(last.lock().unwrap().finished());
        // the machine was made once
        assert_eq!(asked.lock().unwrap().iter().filter(|a| a.starts_with("POST /nodes/pve/qemu vmid")).count(), 1);
    }

    #[tokio::test]
    async fn it_is_finished_without_affinity_and_that_can_be_set_later() {
        let c = proxmox(Asked::default(), "[]").await;
        let shell = Arc::new(Shell::default());
        *shell.code.lock().unwrap() = 255;
        let iso = Making { plan: Plan { system: System::Iso("local:iso/x.iso".into()), ..plan() }, ..making() };
        let last = Mutex::new(iso.clone());
        make(iso, c, shell.clone(), None, vec![], |m| *last.lock().unwrap() = m).await;
        let m = last.lock().unwrap().clone();
        assert!(m.finished() && m.no_affinity.as_ref().unwrap().contains("Copy the command"));
        *shell.code.lock().unwrap() = 0;
        let again: Arc<dyn Ssh> = shell.clone();
        assert_eq!(set_affinity(&m, &again).await, Ok(()));
        assert_eq!(shell.asked.lock().unwrap().last().unwrap(), "root@pve1.home.arpa affinity 104 4-7 <0");
    }

    #[tokio::test]
    async fn an_app_that_fails_does_not_stop_it_and_can_be_tried_again() {
        let c = proxmox(Asked::default(), "[]").await;
        let shell = Arc::new(Shell::default());
        let mut m = making();
        m.plan.app = Some(&starter::STARTERS[1]);
        *shell.code.lock().unwrap() = starter::NO_IMAGE;
        assert_eq!(step(&mut m, Step::App, &c, &shell).await, Ok(()));
        assert!(m.no_app.as_ref().unwrap().contains("download"));
        *shell.code.lock().unwrap() = 0;
        assert_eq!((step(&mut m, Step::App, &c, &shell).await, m.no_app), (Ok(()), None));
    }

    #[tokio::test]
    async fn a_share_that_fails_does_not_stop_it() {
        let c = proxmox(Asked::default(), "[]").await;
        let shell = Arc::new(Shell::default());
        let mut m = making();
        m.plan.shares = vec![Share { server: "nas.lan".into(), path: "/mnt/tank/videos".into(), name: "videos".into(), read_only: true }];
        assert_eq!((step(&mut m, Step::Shares, &c, &shell).await, m.no_shares.len()), (Ok(()), 0));
        assert_eq!(shell.asked.lock().unwrap().len(), 3);
        *shell.code.lock().unwrap() = 32;
        assert_eq!(step(&mut m, Step::Shares, &c, &shell).await, Ok(()));
        assert!(m.no_shares[0].starts_with("videos: The NAS did not give"));
    }

    #[tokio::test]
    async fn unifi_first_and_the_user_if_that_fails() {
        let c = proxmox(Asked::default(), "[]").await;
        let shell: Arc<dyn Ssh> = Arc::new(Shell::default());
        let mut m = making();
        m.plan = Plan { unifi: true, ip: "10.0.0.23".into(), ..plan() };
        assert_eq!(m.plan.steps()[1], Step::Reserve);
        let (u, asked) = crate::net::unifi::tests::gateway(99, true).await;
        assert_eq!(run(&mut m, Step::Reserve, &c, &shell, Some(&u), &[]).await, Ok(()));
        assert_eq!((&m.by_hand, asked.lock().unwrap().len()), (&None, 3));
        // the address of another device stops it before the machine is made
        m.plan = Plan { mac: "BC:24:11:00:00:0A".into(), ip: "10.0.0.20".into(), ..m.plan };
        assert!(run(&mut m, Step::Reserve, &c, &shell, Some(&u), &[]).await.unwrap_err().contains("belongs to"));
        assert_eq!(run(&mut m, Step::Reserve, &c, &shell, None, &[]).await, Ok(()));
        assert!(m.by_hand.is_some());
    }

    #[tokio::test]
    async fn a_typed_number_is_never_replaced() {
        let asked = Asked::default();
        let log = asked.clone();
        let c = server(move |line, _| {
            log.lock().unwrap().push(line.to_string());
            match line {
                "GET /cluster/nextid?vmid=150" => (200, r#"{"data":"150"}"#.into()),
                "GET /cluster/nextid?vmid=151" => (400, r#"{"errors":{"vmid":"VM 151 already exists"}}"#.into()),
                l if l.starts_with("POST") => (200, r#"{"data":"UPID:pve:1:2:3:qmcreate:150:x:"}"#.into()),
                _ => (200, r#"{"data":{"status":"stopped","exitstatus":"OK"}}"#.into()),
            }
        })
        .await;
        let shell = Arc::new(Shell::default());
        let mut m = making();
        m.plan.vmid = Some(151);
        for s in [Step::Download, Step::Make] {
            assert!(step(&mut m, s, &c, &shell).await.unwrap_err().contains("151 is taken"));
        }
        assert!(asked.lock().unwrap().iter().all(|a| a.starts_with("GET /cluster/nextid?")));
        m.plan.vmid = Some(150);
        assert_eq!((step(&mut m, Step::Make, &c, &shell).await, m.vmid), (Ok(()), Some(150)));
    }

    #[tokio::test]
    async fn another_machine_at_the_address_is_left_alone() {
        let shell = Arc::new(Shell::default());
        *shell.code.lock().unwrap() = WRONG_MACHINE;
        let c = proxmox(Asked::default(), "[]").await;
        assert!(step(&mut making(), Step::SetUp, &c, &shell).await.unwrap_err().contains("Another machine"));
    }
}
