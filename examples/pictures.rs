//! Draws the windows with made-up servers into PNG files, without a screen:
//!   cargo run --release --example pictures -- pictures
//! An optional second argument scales them (1.5 for 150%), a third one names an icon whose color
//! scheme is used. The pictures of the README and the ones to look at after a change come from here.

slint::include_modules!();

#[path = "../src/app/view.rs"]
mod view;

use crawlspace::core::appearance::palette;
use crawlspace::core::arrange::{self, Order};
use crawlspace::core::create::{demo_places, mac_of};
use crawlspace::core::icon::{icon_style, ICONS};
use crawlspace::core::pattern::Pattern;
use crawlspace::core::ssh::KeyState;
use crawlspace::core::rights::{Level, Who};
use crawlspace::core::machines::{demo, Action, Link, Progress};
use crawlspace::net::create::Making;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, Rgb8Pixel, VecModel, Window};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

thread_local!(static LAST: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) });

struct Paper(Instant);

impl Platform for Paper {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        LAST.with(|l| *l.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        self.0.elapsed()
    }
}

struct Shot {
    dir: PathBuf,
    scale: f32,
    seed: Option<u32>,
}

impl Shot {
    fn palette(&self, dark: bool) -> crawlspace::core::appearance::Palette {
        palette(self.seed, dark, if dark { 0x4cc2ff } else { 0x005fb8 })
    }

    fn take(&self, window: &Window, w: u32, h: u32, dark: bool, name: &str) {
        // (CRAWLSPACE_ONLY=general,panel draws only these)
        if std::env::var("CRAWLSPACE_ONLY").is_ok_and(|o| !o.split(',').any(|o| name.contains(o))) {
            return;
        }
        view::set_widget_accent(window, self.palette(dark).accent);
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: self.scale });
        let (pw, ph) = ((w as f32 * self.scale) as u32, (h as f32 * self.scale) as u32);
        win.set_size(PhysicalSize::new(pw, ph));
        let mut px = vec![Rgb8Pixel::default(); (pw * ph) as usize];
        // (a few times: animations end, and layouts settle)
        for _ in 0..5 {
            slint::platform::update_timers_and_animations();
            win.request_redraw();
            win.draw_if_needed(|r| {
                r.render(&mut px, pw as usize);
            });
            std::thread::sleep(Duration::from_millis(60));
        }
        let path = self.dir.join(format!("{name}-{}.png", if dark { "dark" } else { "light" }));
        write_png(&path, pw, ph, &px);
        println!("{}", path.display());
    }
}

fn write_png(path: &Path, w: u32, h: u32, px: &[Rgb8Pixel]) {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path).unwrap()), w, h);
    e.set_color(png::ColorType::Rgb);
    let raw: Vec<u8> = px.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    e.write_header().unwrap().write_image_data(&raw).unwrap();
}

/// Backups to another TrueNAS.
fn copies(w: &MainWindow, name: &str) {
    use crawlspace::core::copies::{Copy, Task, Went};
    let at = |hours: i64| Some(chrono::Local::now().timestamp_millis() - hours * 3_600_000);
    let one = |id: &str, gb: u64, task| Copy { id: format!("tank/backups/truenas-{id}"), path: format!("/mnt/tank/backups/truenas-{id}"), used: gb << 30, task, empty: false };
    let task = |id: &str, went, why: &str| Some(Task { source: format!("tank/{id}"), host: "truenas.home.arpa".into(), days: 30, hour: 2, went, at: at(1), why: why.into(), whole: true, ..Default::default() });
    let photos = one("photos", 640, task("photos", Went::Good, ""));
    let running = || task("photos", Went::Running, "").map(|t| Task { moved: crawlspace::core::copies::Moved { percent: Some(37), sent: 18 << 30, total: 48 << 30 }, ..t });
    let g = w.global::<Shares>();
    let c = w.global::<Copies>();
    match name {
        "shares-copies" => {
            let r = crawlspace::core::nas::Reading { datasets: vec![], copies: vec![one("archive", 1434, task("archive", Went::Bad, "Connection refused")), photos], ..crawlspace::core::nas::demo() };
            let row = view::nas_row("truenas-2.home.arpa", Some(&r), "", false, |_, _| Default::default());
            let first = g.get_rows().row_data(0).unwrap();
            g.set_rows(ModelRc::new(VecModel::from(vec![row, first])));
        }
        "shares-backup" => {
            c.set_of("truenas.home.arpa/tank/photos".into());
            c.set_of_name("photos".into());
            c.set_of_on("truenas.home.arpa".into());
            c.set_places(view::strings(["truenas-2.home.arpa: tank, 1.4 TB free"].into_iter()));
            c.set_warning("Both TrueNAS servers are virtual machines on pve. This copy helps when a file or a pool is lost, but not when that host is.".into());
        }
        "backups-ended" => {
            let photos = Copy { empty: true, ..one("photos", 310, None) };
            c.set_opened("truenas-2.home.arpa/tank/backups/truenas-photos".into());
            c.set_row(view::copy_row("truenas-2.home.arpa", &photos));
            c.set_empty(true);
            c.set_can_again(true);
            c.set_new_name("photos".into());
            c.set_parents(view::strings(["tank"].into_iter()));
        }
        "shares-copy" | "backups-copy" => {
            let photos = if name == "backups-copy" { one("photos", 640, running()) } else { photos };
            c.set_running(name == "backups-copy");
            c.set_part(0.37);
            c.set_opened("truenas-2.home.arpa/tank/backups/truenas-photos".into());
            c.set_row(view::copy_row("truenas-2.home.arpa", &photos));
            c.set_renewed(true);
            c.set_there(true);
            c.set_shared(true);
            c.set_new_name("photos".into());
            c.set_parents(view::strings(["tank", "tank/media"].into_iter()));
            c.set_host("truenas.home.arpa".into());
            c.set_share_path(r"\\truenas-2.home.arpa\truenas-photos".into());
        }
        _ => {}
    }
}

/// The pages that are made of lines.
fn sheets(w: &MainWindow, hosts: &[crawlspace::core::machines::Host], name: &str) {
    use crawlspace::core::pages::{self, Kept, NodeUpdates, OneApp, Overview};
    use crawlspace::core::{apps, hardware::Wish, health, history, watch, weekly::Weekly};
    let g = w.global::<Sheets>();
    let m = &hosts[0].reading.machines[if hosts[0].reading.machines[0].name == "media-server" { 0 } else { 1 }];
    let look = crawlspace::net::hardware::demo(m, "basement");
    let drive = watch::Space { name: "/".into(), used: 41 << 30, total: 62 << 30 };
    if name.starts_with("machine") {
        g.set_live(view::lines(&g.get_live(), &pages::live(m, Some(&drive), 80).into_iter().collect::<Vec<_>>()).unwrap_or_default());
        g.set_machine_hardware(view::lines(&g.get_machine_hardware(), &pages::machine_hardware(Some(&look))).unwrap_or_default());
        g.set_machine_kept(view::lines(&g.get_machine_kept(), &pages::machine_kept(Some(&look))).unwrap_or_default());
    }
    let nas = crawlspace::core::nas::Reading { version: "25.10.1".into(), ..crawlspace::core::nas::demo() };
    let list = crawlspace::net::ubuntu::demo("alex@media-server", &Default::default()).apps.unwrap();
    let photos = list.iter().find(|a| a.id == "photos-web").unwrap();
    let wish = Wish { cpus: 6, memory: 8 << 10, ..Wish::of(&look.hardware) };
    let weekly = Weekly { on: true, by_hand: vec!["alex@garage-pi".into()], done: [("alex@web".to_string(), crawlspace::core::weekly::Done { at: 1_798_500_000, text: "11 packages updated".into(), failed: false })].into(), ..Default::default() };
    // (on the page of the TrueNAS, its drive with errors is dismissed)
    let quiet: Vec<_> = watch::health("truenas", &nas.health, &[], &Default::default()).into_iter().map(|i| (i, chrono::Utc::now().timestamp() - 600)).collect();
    let board = crawlspace::core::backups::demo("attic", chrono::Utc::now().timestamp());
    let (of, s) = match name {
        "backups" | "backups-small" => {
            use crawlspace::core::backups::{self as b, Host};
            use crawlspace::core::copies::{Copy, Moved, Task, Went};
            let at = Some(chrono::Local::now().timestamp_millis() - 7 * 3_600_000);
            let copy = |id: &str, gb: u64, went, moved| Copy { id: format!("tank/backups/truenas-{id}"), path: "/mnt/x".into(), used: gb << 30, task: Some(Task { source: format!("tank/{id}"), host: "truenas.home.arpa".into(), days: 30, hour: 2, went, at, whole: true, moved, ..Default::default() }), empty: false };
            let (one, two) = (copy("archive", 1434, Went::Good, Moved::default()), copy("photos", 640, Went::Running, Moved { percent: Some(37), sent: 18 << 30, total: 48 << 30 }));
            let other = b::demo("basement", chrono::Utc::now().timestamp());
            let all = [Host { id: "attic", name: "Attic", machines: &hosts[0].reading.machines, board: Some(Ok(&board)) }, Host { id: "basement", name: "Basement", machines: &hosts[1].reading.machines, board: Some(Ok(&other)) }];
            let mut o = Order::new(&arrange::BACKUPS);
            let s = b::page(&b::Page { hosts: &all, nas: 2, reading: false, copies: &[("truenas-2.home.arpa", "truenas-2", &one), ("truenas-2.home.arpa", "truenas-2", &two)], more: true, starting: &[], stopping: &[], unstopped: &[], stopped: &[], now: chrono::Local::now() }, "", &mut o);
            g.set_finds(true);
            g.set_ways(view::ways(&o));
            return g.set_backups(view::sheet(&g.get_backups(), &s, ""));
        }
        "backups-add" => {
            let all: Vec<_> = nas.datasets.iter().filter(|d| d.is_ours()).map(|d| (d.id.clone(), d.name().to_string(), format!("{} on truenas, {}", d.id, crawlspace::core::machines::size(d.used)))).collect();
            ("Backups", crawlspace::core::backups::pick(&all))
        }
        "backups-machine" => {
            let run = board.runs.first().map(|r| crawlspace::core::backups::run_line("attic", r, Some("Backing Up"), false));
            let page = pages::backups(&Kept { look: &look, naming: None, storage: 0, can_plan: true, running: run, busy: None });
            ("Backups", crawlspace::core::sheet::Sheet { title: "Backups of media-server".into(), ..page })
        }
        "overview" | "overview-dismissed" | "sheet-dismissed" => {
            let place = || watch::Place::Connections;
            let drive = watch::space(watch::Kind::Drive, "web", &watch::Space { name: "/".into(), used: 29 << 30, total: 32 << 30 }, &Default::default()).unwrap().at(place());
            let items: Vec<_> = watch::health("truenas", &nas.health, &[], &Default::default()).into_iter().chain([drive]).chain(watch::apps("media-server", &list, &[], &Default::default())).map(|i| i.at(place())).collect();
            let quiet: Vec<_> = items.iter().take(1).cloned().map(|i| (i, chrono::Utc::now().timestamp() - 600)).collect();
            if name == "sheet-dismissed" {
                g.set_now(view::sheet(&g.get_now(), &pages::dismissed(&quiet), "Overview"));
                return g.set_open(true);
            }
            let (items, quiet) = if name == "overview" { (items, vec![]) } else { (items[1..].to_vec(), quiet) };
            let spaces = [("truenas.home.arpa".to_string(), "truenas".to_string(), nas.space.clone(), String::new())];
            let s = pages::overview(&Overview { running: board.runs.first().map(|r| crawlspace::core::backups::run_line("attic", r, Some("files"), false)).into_iter().collect(), items: &items, dismissed: &quiet, busy: &[], windows: &[], certificates: &[("a".into(), "files".into()), ("b".into(), "desk".into())], updates: ("13 Updates on 2 Servers".into(), "3 of them for security. Checked 21:05".into(), true), old_shares: ("Old Shares".into(), "2 do not answer. Replace or remove them on all servers at once".into()), weekly: &weekly, hosts, nas: &spaces, history: &history::demo(chrono::Utc::now().timestamp()), limit: 80 });
            return g.set_overview(view::sheet(&g.get_overview(), &s, ""));
        }
        "settings" | "settings-small" => {
            let s = pages::settings(&pages::Set { hosts, nas: (2, 2), unifi: Some(Some(true)), weekly: true, autostart: true, look: "Follows Windows, neutral colors".into(), update: "You have the newest version, 0.10.0.".into(), version: "0.10.0", ..Default::default() });
            return g.set_settings(view::sheet(&g.get_settings(), &s, ""));
        }
        "sheet-proxmox" => {
            let mut host = hosts[0].clone();
            host.reading.nodes[0].updates = 4;
            ("Machines", pages::host(&pages::OneHost { host: &host, node: &host.reading.nodes[0], can_ssh: true, limit: 80 }))
        }
        "sheet-hardware" => ("media-server", pages::hardware(&look, "attic", 101, &wish, Some(5222 << 20), Some(&drive), true, None)),
        "sheet-disk" => ("Hardware", pages::disk(&look, "scsi0", (2, 1), true, None)),
        "sheet-number" => ("Hardware", pages::number(&look, 101, "110", Some(true), None)),
        "sheet-host" => ("Hardware", pages::move_to(&look, "attic", (0, 0), None)),
        "sheet-snapshots" => ("media-server", pages::snapshots(&Kept { look: &look, naming: Some("before-cleanup"), storage: 0, can_plan: true, running: None, busy: None })),
        "sheet-app" => ("media-server", pages::app(&OneApp { app: photos, details: Some(&apps::demo_details(photos)), host: "media-server.home.arpa", server: "media-server", shares: &[("/mnt/videos".into(), "truenas.home.arpa:/mnt/tank/videos".into(), true)], group: &[list.iter().find(|a| a.id == "photos-database").unwrap()], follow: false, copied: false, busy: None })),
        "sheet-truenas" => ("Shares", pages::nas("truenas.home.arpa", &nas, &[("sda", 34), ("sdb", 35), ("sdc", 34), ("sdd", 41)].into_iter().map(|(n, t)| (n.to_string(), t)).collect(), 80, true, &[], &quiet)),
        "sheet-older" => ("photos", pages::older(678 << 30, 38 << 30, Some(&health::demo_versions("tank/photos")), true, 30, false, &pages::Nights { days: Some(14), backup: None, busy: false })),
        "sheet-weekly" => ("Overview", pages::weekly(&weekly, &[("alex@web".into(), "web".into(), true), ("alex@garage-pi".into(), "garage-pi".into(), false)], true, "The next time is Sunday at 04:00")),
        "sheet-history" => ("Overview", pages::history(&history::demo(chrono::Utc::now().timestamp()))),
        "sheet-node" => ("Overview", pages::node(&NodeUpdates { name: "attic", packages: Some(Ok(vec!["pve-manager 9.1.4".into(), "qemu-server 9.1.2".into()])), restart: true, log: &[], busy: None })),
        _ => return,
    };
    g.set_now(view::sheet(&g.get_now(), &s, of));
    g.set_open(true);
}

/// What the list says of the made-up machines.
fn known(h: &crawlspace::core::machines::Host, m: &crawlspace::core::machines::Machine) -> view::Known {
    let k = |key, system: &str, word: Option<(i32, &str)>| view::Known { target: format!("alex@{}.home.arpa", m.name), key: Some(key), system: system.into(), word: word.map(|(d, t)| (d, t.into())), picked: m.name != "web", ..Default::default() };
    match (h.id.as_str(), m.name.as_str()) {
        ("attic", "media-server") => k(KeyState::Works, "Ubuntu 24.04.3 LTS", Some((1, "12 updates"))),
        (_, "files") => k(KeyState::Works, "Ubuntu 26.04 LTS", Some((0, "Up to date"))),
        (_, "web") => k(KeyState::NotThere, "Ubuntu 24.04.3 LTS", None),
        _ => view::Known { picked: m.name == "test-bench", ..Default::default() },
    }
}

/// The list of machines, with one that is not on Proxmox.
fn machines(m: &Machines, hosts: &[crawlspace::core::machines::Host], name: &str) {
    let own = view::Known { target: "alex@garage-pi.home.arpa".into(), key: Some(KeyState::Works), system: "Ubuntu 24.04.3 LTS".into(), word: Some((1, "1 update".into())), updates: true, ..Default::default() };
    let mut o = Order::new(&arrange::MACHINES);
    match name {
        "machines-grouped" | "machines-grouped-small" => o.pick(2, 1),
        "machines-filtered" => o.pick(0, 3),
        _ => {}
    }
    m.set_ways(view::ways(&o));
    view::machines(m, hosts, known, vec![("garage-pi.home.arpa".into(), view::own_row(0, "garage-pi", "garage-pi.home.arpa", own))], &mut o);
}

/// The made-up Ubuntu server that is open.
fn servers(w: &MainWindow, name: &str) {
    let g = w.global::<Servers>();
    let m = w.global::<Machines>();
    g.set_summary("13 Updates on 2 Servers".into());
    g.set_about_summary("3 of them for security. Checked 21:05".into());
    g.set_can_update_all(true);
    g.set_snapshot(true);
    if name == "machines-select" {
        m.set_selected("3 selected".into());
        let one = |text: &str, question: &str| BulkRow { text: text.into(), question: question.into() };
        m.set_bulk(view::bulk(&m.get_bulk(), vec![one("Update", ""), one("Start", ""), one("Restart", "Restart media-server and files?"), one("Shut Down", "Shut down media-server and files?")]).unwrap());
        m.set_selecting(true);
    }
    let share = |source: &str, target: &str, state, text: &str, can_mount| ShareRow { source: source.into(), target: target.into(), state, state_text: text.into(), question: "Take it off?".into(), can_mount };
    let shares = vec![
        share("truenas.home.arpa:/mnt/tank/videos, by NFS", "/mnt/videos", 0, "Mounted", false),
        share("old-nas.home.arpa:/volume1/video, by NFS. Not added by Crawlspace", "/mnt/old-nas", 2, "Not mounted", true),
    ];
    let sources = vec![
        SourceRow { id: "1".into(), site: "download.docker.com/linux/ubuntu".into(), about: "noble. Its updates come with the others".into(), state: 0, state_text: "On".into(), on: true },
        SourceRow { id: "2".into(), site: "packages.example.com/apt".into(), about: "noble. The upgrade turned it off, and it could not be turned on for this release yet. Each check tries again".into(), state: 1, state_text: "Off".into(), on: false },
    ];
    let app = |container, name: &str, about: &str, state, text: &str| AppRow { id: name.into(), container, name: name.into(), about: about.into(), state, state_text: text.into(), first: if state == 3 { "Start" } else { "Restart" }.into(), second: if state == 3 { "" } else { "Stop" }.into(), web: name == "photos-web" || name == "jellyfin", ready: true, on: "media-server".into(), at: "media".into(), ..Default::default() };
    let apps = vec![
        app(false, "jellyfin", "Jellyfin Media Server", 0, "Running"),
        app(true, "photos-database", "Container of postgres:17. Part of photos", 0, "Running"),
        app(true, "photos-web", "Container of example/photos:2. Part of photos", 0, "Running"),
        app(false, "sonarr", "Sonarr Daemon. It ended with: The port 8989 is in use", 2, "Problem"),
        app(true, "speedtest", "Container of example/speedtest. Stays off when the server restarts", 3, "Off"),
    ];
    if name.starts_with("apps") {
        let g = w.global::<Apps>();
        let mut all: Vec<AppRow> = apps.iter().cloned().map(|a| AppRow { about: match a.name.as_str() { "sonarr" => "On media-server. It ended with: The port 8989 is in use", "speedtest" => "On media-server. Stays off when the server restarts", _ => "On media-server" }.into(), ..a }).collect();
        all[2] = AppRow { state: 1, state_text: "Restarting…".into(), ready: false, ..all[2].clone() };
        if name == "apps-select" {
            (all[0].picked, all[1].picked) = (true, true);
        }
        all.push(AppRow { on: "web".into(), at: "web".into(), web: true, ..app(true, "uptime-kuma", "On web", 0, "Running") });
        let mut o = Order::new(&arrange::APPS);
        if name == "apps-grouped" {
            o.pick(2, 1);
        }
        g.set_ways(view::ways(&o));
        view::apps(&g, all, &mut o);
        g.set_any(true);
        if name == "apps-select" {
            g.set_selecting(true);
            g.set_selected("2 selected".into());
            g.set_bulk(ModelRc::new(VecModel::from(["Restart", "Stop"].map(|t| BulkRow { text: t.into(), ..Default::default() }).to_vec())));
        }
        (g.set_state(2), g.set_state_text("1 problem".into()));
        g.set_away(ModelRc::new(VecModel::from(vec![AwayRow { key: "k".into(), name: "files".into(), about: "The key of this PC is not on it yet. Its page puts it there".into(), bad: false }])));
    }
    let differences = vec![DifferenceRow { title: "Time zone".into(), change: "Etc/UTC becomes Europe/Amsterdam".into() }];
    g.set_known(!["machine-off", "machine-delete", "machine-windows", "machine-key"].contains(&name));
    let all = ServerRow {
        whole: "attic".into(),
        host: "attic".into(),
        vmid: 101,
        name: "media-server".into(),
        system: "Ubuntu 24.04.3 LTS".into(),
        checked_at: "Checked 21:05".into(),
        updates: "12 Updates".into(),
        about_updates: "3 of them for security".into(),
        about_setup: "1 thing differs: time zone".into(),
        about_sources: "2 besides Ubuntu's own, 1 of them is off".into(),
        state: 1,
        state_text: "12 updates".into(),
        checked: true,
        action: "Update Now".into(),
        fstab: "UUID=1 / ext4 defaults 0 1\n# Crawlspace: videos\ntruenas.home.arpa:/mnt/tank/videos /mnt/videos nfs4 ro,nofail,_netdev 0 0".into(),
        shares: ModelRc::new(VecModel::from(shares)), differences: ModelRc::new(VecModel::from(differences)), next: "26.04.1 LTS".into(), about_next: "First a snapshot, then all updates. It takes up to an hour and ends with a restart. Settings files that somebody changed stay. Ubuntu turns off the sources that are not its own: download.docker.com/linux/ubuntu. Crawlspace turns each one on again afterwards, if it has something for the new release".into(), sources: ModelRc::new(VecModel::from(sources)), apps_known: true, apps: ModelRc::new(VecModel::from(apps)), last: "Last Update".into(), last_about: "Today 15:20, took 4 minutes. 23 packages updated, 1 new. 1 changed settings file kept".into(), last_kept: "/etc/ssh/sshd_config".into(), last_packages: "New\nlinux-image-6.8.0-91-generic  6.8.0-91.92\n\nUpdated\ncurl  8.5.0-2ubuntu10.6 to 8.5.0-2ubuntu10.7\nopenssh-server  1:9.6p1-3ubuntu13.13 to 1:9.6p1-3ubuntu13.14".into(),
        about_apps: "4 run, 1 is off. sonarr: The port 8989 is in use".into(),
        apps_state: 2,
        apps_text: "1 problem".into(),
        about_shares: "videos and old-nas, from truenas and old-nas".into(),
        shares_state: 2,
        shares_text: "1 not mounted".into(),
        weekly: "This server takes part. Sunday at 04:00".into(),
        ..Default::default()
    };
    let had = ModelRc::new(VecModel::from(vec![share("old-nas.home.arpa:/mnt/pool/music, read only", "/mnt/music", 0, "", false), share("old-nas.home.arpa:/mnt/pool/photos", "/mnt/photos", 0, "", false)]));
    g.set_old_title(if name == "machines" { "Old Shares" } else { "" }.into());
    g.set_old_about("2 not mounted or without an answer, 1 taken off. Replace or remove them on all servers at once".into());
    if name.starts_with("old-shares") {
        let done = name == "old-shares-done";
        let old = |source: &str, on: &str, note: &str, choice| OldRow { source: source.into(), on: on.into(), note: note.into(), choice };
        g.set_old_choices(view::strings(["Leave It", "Remove", "truenas.home.arpa:/mnt/tank/music", "truenas.home.arpa:/mnt/tank/videos"].into_iter()));
        g.set_old(ModelRc::new(VecModel::from(vec![
            old("old-nas.home.arpa:/mnt/pool/downloads", "files at /mnt/downloads", "", 1),
            old("old-nas.home.arpa:/mnt/pool/music", "media-server at /mnt/music, read only, taken off", ". /mnt/tank/music fits by its name", 0),
            old("old-nas.home.arpa:/mnt/pool/videos", "media-server at /mnt/videos, read only; files at /mnt/videos; web at /mnt/films, read only", "", 3),
        ])));
        g.set_old_force(true);
        g.set_old_ready(true);
        g.set_moving(done);
        g.set_move_note("2 of 4 done. It goes on while you use other pages.".into());
        let row = |key: &str, name: &str, about: &str, state, text: &str| MovedRow { key: key.into(), name: name.into(), about: about.into(), state, state_text: text.into() };
        g.set_moved(ModelRc::new(VecModel::from(if done { vec![
            row("1", "files", "/mnt/downloads comes off", 0, "Done"),
            row("2", "web", &format!("/mnt/films gets truenas.home.arpa:/mnt/tank/videos. {}", crawlspace::core::ubuntu::why(Some(48))), 2, "Not done"),
            row("3", "files", "Changing /mnt/videos: mounting it…", 1, "Working…"),
            row("4", "media-server", "/mnt/videos gets truenas.home.arpa:/mnt/tank/videos", 3, "Waiting"),
        ] } else { vec![] })));
    }
    g.set_now(match name {
        "machine-now" => ServerRow { busy: true, state_text: "Installing updates…".into(), doing: "Installing 23 packages, 45% done. Now openssh-server".into(), log: "Unpacking openssh-server (1:9.6p1-3ubuntu13.14) over (1:9.6p1-3ubuntu13.13) ...\nSetting up curl (8.5.0-2ubuntu10.7) ...\nSetting up openssh-server (1:9.6p1-3ubuntu13.14) ...".into(), ..all },
        "machine-stuck" => ServerRow { stuck: true, state: 2, state_text: "Problem".into(), problem: crawlspace::core::ubuntu::why(None).into(), checked: false, checked_at: "".into(), updates: "Updates Not Checked".into(), action: "".into(), next: "".into(), last: "".into(), shares: Default::default(), sources: Default::default(), differences: Default::default(), had, ..all },
        "machine-had" => ServerRow { had, ..all },
        "machine-own" => ServerRow { host: "own".into(), whole: "own".into(), vmid: 0, name: "garage-pi".into(), updates: "1 Update".into(), about_updates: "".into(), next: "".into(), about_setup: "It has all of it".into(), shares: Default::default(), sources: Default::default(), differences: Default::default(), last: "".into(), ..all },
        _ => all,
    });
    g.set_opened(match name { "add-server" => "add", "ssh-key" => "key", "old-shares" | "old-shares-done" | "old-shares-small" => "old", _ => "" }.into());
    g.set_inside(match name { "machine-mount" => 1, "machine-fstab" => 2, "machine-share" => 3, "machine-last" | "machine-now" => 4, "machine-network" | "machine-name-held" => 5, "machine-sources" => 6, "machine-ubuntu" | "machine-ubuntu-small" => 7, "machine-shares" | "machine-had" => 8, "machine-apps" => 9, "machine-setup" => 20, _ => 0 });
}

/// Its users and groups: the lists, or one of their pages.
fn people(g: &People, name: &str) {
    use crawlspace::core::accounts;
    let all = accounts::demo();
    g.set_servers(2);
    g.set_ready(true);
    let mut o = Order::new(&arrange::PEOPLE);
    g.set_ways(view::ways(&o));
    view::people(g, &all, &mut o);
    let members = view::members(&all);
    let with = |names: &[&str], kind| ModelRc::new(VecModel::from(names.iter().map(|n| PickRow { key: (*n).into(), name: (*n).into(), details: members(n).into(), kind, on: true, ..Default::default() }).collect::<Vec<_>>()));
    let form = |f, name: &str| {
        g.set_form(f);
        g.set_name(name.into());
    };
    let picked = [(("truenas.home.arpa".to_string(), "/mnt/tank/archive".to_string()), Level::Read)].into();
    let sam = accounts::people(&all).into_iter().find(|a| a.name == "sam").unwrap();
    match name {
        "people-add" => {
            form(1, "alex");
            g.set_with(with(&["family"], 1));
            g.set_message("This name is taken already.".into());
        }
        "people-person" | "people-datasets" => {
            form(3, "sam");
            g.set_signs_in(true);
            g.set_places("truenas.home.arpa and truenas-2.home.arpa".into());
            g.set_with(with(&["guests"], 1));
            let (rows, adds) = view::opens(&all, &sam, true, &sam.with, &picked);
            g.set_opens(ModelRc::new(VecModel::from(rows)));
            g.set_opening(true);
            g.set_touched(true);
            g.set_adds(ModelRc::new(VecModel::from(adds)));
            if name == "people-datasets" {
                g.set_adds_count(view::pick(&g.get_adds(), 1, true));
                g.set_inside(2);
            }
        }
        "people-clash" => {
            form(3, "sam");
            g.set_signs_in(true);
            g.set_lacking(true);
            g.set_clash(true);
            g.set_places("truenas.home.arpa".into());
            g.set_note("Missing on truenas-2.home.arpa, where its number 3103 belongs to the user kim. Press Give a New Number below to make it the same everywhere.".into());
        }
        "people-group" => {
            form(4, "family");
            g.set_places("truenas.home.arpa and truenas-2.home.arpa".into());
            g.set_with(with(&["alex"], 0));
            let family = accounts::groups(&all).into_iter().find(|a| a.name == "family").unwrap();
            g.set_opens(ModelRc::new(VecModel::from(view::opens(&all, &family, false, &[], &Default::default()).0)));
        }
        "people-numbers" => {
            form(6, "");
            let files = [("truenas.home.arpa".to_string(), Ok(vec![accounts::Files { number: 4000, dataset: "tank/photos".into(), files: 312 }])), ("truenas-2.home.arpa".to_string(), Ok(vec![]))].into();
            view::numbers(g, &all, &files, &[4000, 4001]);
        }
        _ => {}
    }
}

/// Who has access to a made-up dataset.
fn about(d: &crawlspace::core::nas::Dataset, selecting: bool) -> view::About {
    let who = match d.name() {
        "videos" => "family and media-server can change it, guests can read it",
        "photos" | "audio" => "family can change it",
        _ => "Nobody has access",
    };
    let trouble = if d.name() == "archive" { "web can\u{2019}t open some folders in it. Open it to solve that" } else { "" };
    view::About { who: who.into(), trouble: trouble.into(), working: false, picked: selecting && ["videos", "photos", "audio"].contains(&d.name()) }
}

/// A made-up TrueNAS, with a dataset that is about to be shared.
fn truenas(g: &Shares, name: &str) {
    use crawlspace::core::nas::{changes, demo, Wish};
    let r = demo();
    let row = view::nas_row("truenas.home.arpa", Some(&r), "", false, |_, d| about(d, name == "shares-select"));
    let mut o = Order::new(&arrange::SHARES);
    if name == "shares-sorted" {
        o.pick(1, 2);
        o.pick(2, 1);
    }
    g.set_ways(view::ways(&o));
    view::nas(g, vec![NasRow { ssh: "Set Up SSH".into(), ..row }], &mut o);
    let d = &r.datasets[2];
    let w = Wish { smb: true, nfs: true, writers: vec!["media-server.home.arpa".into()], owner: Some(("media".into(), "media".into())), ..Default::default() };
    let row = |(t, d): (String, String)| ChangeRow { title: t.into(), details: d.into() };
    let mut rows: Vec<ChangeRow> = changes(&r, d, &w).unwrap().iter().map(|c| row(c.text())).collect();
    rows.push(row(("Mount It on media-server".into(), "At /mnt/audio, read and change, now and at each start".into())));
    g.set_changes(ModelRc::new(VecModel::from(rows)));
    g.set_smb(true);
    g.set_nfs(true);
    g.set_network("192.168.1.0/24".into());
    g.set_new_network(true);
    g.set_owners(view::strings(["Automatic (servers)", "The User on the Server", "alex", "media"].into_iter()));
    g.set_owner(3);
    let row_of = |n: &str, d: &str, kind, level| WhoRow { key: n.into(), name: n.into(), details: d.into(), kind, level, by: Default::default() };
    let list = |rows: Vec<WhoRow>| ModelRc::new(VecModel::from(rows));
    let all = crawlspace::core::accounts::demo();
    let open = |inside| {
        g.set_opened("truenas.home.arpa/tank/audio".into());
        g.set_inside(inside);
        g.set_title("audio".into());
        g.set_touched(true);
        g.set_line("tank/audio on truenas.home.arpa, 86 GB".into());
        g.set_backup("Back Up".into());
        g.set_backup_text("Replicated to another TrueNAS each night, read-only, with snapshots".into());
        g.set_people_ready(true);
        g.set_people_hint("Who can open it from Windows".into());
        g.set_servers_hint("Where it is mounted, at /mnt/audio".into());
        g.set_options_text("Only the servers above can connect. What they write belongs to media".into());
        g.set_reset_title("audio".into());
        g.set_reset_servers("They keep what they can do now. media-server can change it".into());
        let levels: Vec<(Who, String, Level)> = all["truenas.home.arpa"].people("/mnt/tank/audio").into_iter().map(|(w, n, l)| { let l = if n == "guests" { Level::Read } else { l }; (w, n, l) }).collect();
        let (rows, adds) = view::who(&all, "truenas.home.arpa", "/mnt/tank/audio", &levels, |_, l| l != Level::None);
        g.set_people(list(rows));
        g.set_adds(ModelRc::new(VecModel::from(adds)));
        g.set_servers(list(vec![row_of("media-server", "VM 101 on pve. Mounted", 2, 2), row_of("web", "Gets it when you press Save", 2, 1)]));
    };
    match name {
        "shares-open" | "shares-open-small" => open(0),
        "shares-add-people" => {
            open(1);
            g.set_adds_count(view::pick(&g.get_adds(), 0, true));
        }
        "shares-options" => open(3),
        "shares-reset" => open(4),
        "shares-reset-many" => {
            open(4);
            g.set_many(true);
            g.set_straight(true);
            g.set_opened("many".into());
            g.set_title("19 Datasets".into());
            g.set_reset_title("archive, audio, books and 16 more".into());
            g.set_usual("alex can change them, sam can read them".into());
            g.set_reset_nobody(crawlspace::core::accounts::nobody(&["archive", "books", "music"], 19).into());
            g.set_reset_servers("They keep what they can do now".into());
            g.set_people(list(vec![row_of(crawlspace::core::accounts::EVERYBODY, "Could open it until now. Left out, unless you pick something else", 1, 1), row_of("family", "Read and change in audio, photos, videos and 5 more", 1, 0), row_of("sam", "Read only in photos", 0, 0)]));
        }
        "shares-select" => {
            g.set_selecting(true);
            g.set_selected("3 selected".into());
            g.set_bulk(ModelRc::new(VecModel::from(["Change", "Back Up", "Reset Permissions"].map(|t| BulkRow { text: t.into(), ..Default::default() }).to_vec())));
        }
        "shares-many" => {
            open(0);
            g.set_many(true);
            g.set_opened("many".into());
            g.set_title("3 Datasets".into());
            g.set_line("audio, photos and videos. What you leave on Don\u{2019}t Change stays as it is in each of them.".into());
            g.set_smb_text("On for all 3".into());
            g.set_nfs_text("On for videos".into());
            g.set_nfs_pick(1);
            g.set_people_hint("Who can open at least one of them from Windows".into());
            g.set_servers_hint("Each is mounted at /mnt, under its own name".into());
            g.set_people(list(vec![row_of("family", "Read and change in all 3", 1, 0), row_of("guests", "Read only in videos", 1, 2)]));
            g.set_servers(list(vec![row_of("media-server", "Read and change in videos", 2, 0), row_of("web", "Added now. Gets it when you press Save", 2, 2)]));
            g.set_changes(ModelRc::new(VecModel::from(vec![row(("Share It by NFS".into(), "audio and photos".into())), row(("Let guests Read It".into(), "audio and photos. Also the files and folders that are there now".into())), row(("Mount It on web".into(), "All 3".into()))])));
        }
        _ => {}
    }
    if name == "shares-closing" {
        open(0);
        g.set_closing("Mounted now on media-server. They stay allowed, unless you pick No Access for them. Not checked: web. If one of them uses it, press Add for it, or it loses the share. Also connected to this TrueNAS: 192.168.1.77. If it uses this dataset, press Add for it, too.".into());
        g.set_closed("media-server can\u{2019}t open some folders in it".into());
        let d = &r.datasets[4];
        let w = Wish { all: Default::default(), readers: vec!["web.home.arpa".into()], ..Wish::of(&r, d) };
        g.set_changes(ModelRc::new(VecModel::from(changes(&r, d, &w).unwrap().iter().map(|c| row(c.text())).collect::<Vec<_>>())));
    }
    if name == "shares-found" {
        open(0);
        g.set_offer("They were not made by Crawlspace. Now: 192.168.1.21 may read and change; web.home.arpa may read and change.".into());
        g.set_can_take_over(true);
        g.set_smb(false);
        g.set_new_network(false);
        g.set_changes(ModelRc::default());
        g.set_touched(false);
    }
    if name == "shares" {
        g.set_notice("videos is changed.".into());
    }
    if name == "shares-add" {
        g.set_new_on("truenas.home.arpa".into());
        g.set_parents(view::strings(["tank"].into_iter()));
    }
    if name == "edit-truenas" {
        g.set_editing("truenas.home.arpa".into());
        g.set_address("truenas.home.arpa".into());
        g.set_user("truenas_admin".into());
    }
    if name == "connect-truenas" {
        g.set_user("truenas_admin".into());
        g.set_address("nas-2.home.arpa".into());
        g.set_found_text("These look like a TrueNAS by their names. Nothing is sent to one before you press Add.".into());
        let found = |a: &str, d: &str, good| FoundRow { address: a.into(), details: d.into(), good };
        g.set_found(ModelRc::new(VecModel::from(vec![found("nas-2.home.arpa", "vm-nas-2, VM 113 on pve", true), found("", "vm-nas-1, VM 112 on pve. Give it one on its page under Machines, with Network", false)])));
    }
}

/// The page for a new machine, or how far one is.
fn new_machine(w: &New, name: &str) {
    w.set_open(true);
    let mut place = demo_places().remove(0);
    if name == "new-machine-small" {
        place.storages.push(crawlspace::core::create::Storage { name: "tank".into(), free: 900 << 30, files: false });
        w.set_message("There is a machine called vm-photos-1 already.".into());
    }
    w.set_places(view::strings(["Attic", "Basement"].into_iter()));
    view::place(w, &place, "alex", None);
    w.set_name("photos".into());
    w.set_full_name("vm-photos-1".into());
    w.set_disk(60);
    w.set_memory(8);
    w.set_cpus(4);
    w.set_affinity(name != "new-machine-no-affinity");
    w.set_affinity_missing(name == "new-machine-no-affinity");
    w.set_cores(ModelRc::new(VecModel::from((0..16).map(|i| (4..8).contains(&i)).collect::<Vec<_>>())));
    w.set_mac(mac_of([0x5e, 0x0a, 0x73]).into());
    w.set_dns("photos-1.home.arpa".into());
    w.set_vmid("150".into());
    w.set_vmid_note("150 is free.".into());
    w.set_ip("192.168.1.23".into());
    w.set_ip_note("A suggestion: DNS has no name for it and nothing answers there. A reservation without a name can't be seen.".into());
    w.set_shares(ModelRc::new(VecModel::from(vec![
        ShareChoice { name: "videos".into(), source: "truenas.home.arpa:/mnt/tank/videos".into(), how: 1 },
        ShareChoice { name: "photos".into(), source: "truenas.home.arpa:/mnt/tank/photos".into(), how: 0 },
    ])));
    w.set_unifi(name == "new-machine" || name.starts_with("making"));
    if name.starts_with("making") {
        let plan = view::plan(w, &place, "alex", "key", &Default::default());
        let done = plan.steps().len();
        let mut m = Making { plan, image_storage: "local".into(), server: "pve1.home.arpa".into(), affinity_key: String::new(), by_hand: None, no_affinity: None, no_shares: vec![], no_app: None, vmid: Some(104), done, failed: None };
        if name == "making-done-no-affinity" {
            m.no_shares = vec!["videos: The NAS did not give this share. Check the path, and that the NAS allows this server.".into()];
            m.no_affinity = Some("Proxmox does not let Crawlspace set it yet. Copy the command and run it on this server, once for a whole cluster.".into());
        }
        if name == "making" {
            m.done = 5;
        } else if name == "making-failed" || name == "making-clean-up" {
            w.set_cleaning((name == "making-clean-up") as i32);
            m.done = 7;
            m.by_hand = Some("UniFi does not answer.".into());
            m.failed = Some("Nothing answers at photos-1.home.arpa. Check in your router that the name and its address belong to BC:24:11:5E:0A:73, restart the machine, and try again.".into());
        }
        view::making(w, &m, "Attic");
    }
}

fn main() {
    slint::platform::set_platform(Box::new(Paper(Instant::now()))).unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(args.first().map_or("pictures", |s| s));
    std::fs::create_dir_all(&dir).unwrap();
    let scale = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let shot = Shot { dir, scale, seed: args.get(2).map(|id| icon_style(id).seed) };
    // for a PC without Windows' fonts
    let icon_font = std::env::var("CRAWLSPACE_ICON_FONT").unwrap_or("Segoe Fluent Icons".into());

    // only those with this in their name
    let only = std::env::var("CRAWLSPACE_ONLY").ok();

    let mut hosts = demo();
    hosts[1].set_note(101, Some(Progress::Busy(Action::Restart)));
    let mut nameless = demo();
    nameless[0].reading.machines[0].dns = None;
    nameless[0].reading.machines[0].unnamed = Some(("media-1.home.arpa".into(), crawlspace::core::machines::Unnamed::Unknown));
    let nobody = vec![];
    let mut broken = demo();
    broken[0].set_note(101, Some(Progress::Failed(Action::ShutDown)));
    broken[1].link = Link::Failed("The server's certificate has changed. If you installed it again, press Trust New Certificate.".into());

    // a cluster that is connected through both of its hosts, and lacks something
    let mut cluster = demo();
    cluster[0].reading.cluster = "home".into();
    cluster[0].reading.nodes[0].name = "attic".into();
    let more = crawlspace::core::machines::Node { name: "basement".into(), ..cluster[1].reading.nodes[0].clone() };
    cluster[0].reading.nodes.push(more);
    cluster[0].reading.id = "c1".into();
    let way = |node: &str, used| crawlspace::core::machines::Way { address: format!("{node}.home.arpa"), node: node.into(), used, foreign: false };
    cluster[0].reading.ways = vec![way("attic", true), way("basement", false)];
    cluster[1].reading = cluster[0].reading.clone();

    for dark in [false, true] {
        for (name, page, hosts, opened, ask, width, height) in [
            ("machines", 0, &hosts, "", 0, 1040, 1000),
            ("machines-small", 0, &hosts, "", 0, 780, 480),
            ("machines-grouped", 0, &hosts, "", 0, 1040, 1000),
            ("machines-grouped-small", 0, &hosts, "", 0, 780, 480),
            ("machines-filtered", 0, &hosts, "", 0, 1040, 760),
            ("machines-select", 0, &hosts, "", 0, 1040, 760),
            ("machines-problem", 0, &broken, "", 0, 1040, 760),
            ("machine", 0, &hosts, "attic/101", 0, 1040, 1100),
            ("machine-small", 0, &hosts, "attic/101", 0, 780, 480),
            ("machine-off", 0, &hosts, "attic/103", 0, 1040, 600),
            ("machine-windows", 0, &hosts, "attic/104", 0, 1040, 600),
            ("machine-key", 0, &hosts, "basement/102", 0, 1040, 600),
            ("machine-own", 0, &hosts, "own/0", 0, 1040, 760),
            ("machine-shut-down", 0, &broken, "attic/101", 1, 1040, 600),
            ("machine-delete", 0, &hosts, "attic/103", 5, 1040, 600),
            ("machine-network", 0, &nameless, "attic/101", 0, 1040, 600),
            ("machine-name-held", 0, &nameless, "attic/101", 0, 780, 480),
            ("machine-mount", 0, &hosts, "attic/101", 0, 1040, 600),
            ("machine-share", 0, &hosts, "attic/101", 0, 1040, 760),
            ("machine-stuck", 0, &hosts, "attic/101", 0, 1040, 760),
            ("machine-had", 0, &hosts, "attic/101", 0, 1040, 900),
            ("old-shares", 0, &hosts, "", 0, 1040, 760),
            ("old-shares-done", 0, &hosts, "", 0, 1040, 900),
            ("old-shares-small", 0, &hosts, "", 0, 780, 700),
            ("machine-last", 0, &hosts, "attic/101", 0, 1040, 600),
            ("machine-now", 0, &hosts, "attic/101", 0, 1040, 600),
            ("machine-sources", 0, &hosts, "attic/101", 0, 1040, 600),
            ("machine-ubuntu", 0, &hosts, "attic/101", 0, 1040, 760),
            ("machine-ubuntu-small", 0, &hosts, "attic/101", 0, 780, 520),
            ("machine-shares", 0, &hosts, "attic/101", 0, 1040, 600),
            ("machine-apps", 0, &hosts, "attic/101", 0, 1040, 600),
            ("machine-setup", 0, &hosts, "attic/101", 0, 1040, 480),
            ("machine-fstab", 0, &hosts, "attic/101", 0, 1040, 480),
            ("add-server", 0, &hosts, "", 0, 1040, 480),
            ("machine-defaults", 14, &hosts, "", 0, 1040, 1000),
            ("first-addresses", 14, &hosts, "", 0, 1040, 600),
            ("warnings", 15, &hosts, "", 0, 1040, 760),
            ("settings", 13, &hosts, "", 0, 1040, 760),
            ("settings-small", 13, &hosts, "", 0, 780, 520),
            ("ssh-key", 14, &hosts, "", 0, 1040, 760),
            ("apps", 11, &hosts, "", 0, 1040, 760),
            ("apps-grouped", 11, &hosts, "", 0, 1040, 760),
            ("apps-select", 11, &hosts, "", 0, 1040, 760),
            ("apps-small", 11, &hosts, "", 0, 780, 480),
            ("connections", 2, &cluster, "", 0, 1040, 760),
            ("connections-problem", 2, &broken, "", 0, 1040, 760),
            ("connections-empty", 2, &nobody, "", 0, 1040, 760),
            ("connections-small", 2, &hosts, "", 0, 780, 700),
            ("connections-add", 2, &hosts, "", 0, 1040, 760),
            ("connections-add-cluster", 2, &hosts, "", 0, 1040, 860),
            ("connections-edit", 2, &cluster, "", 0, 1040, 860),
            ("connections-edit-small", 2, &cluster, "", 0, 780, 700),
            ("connections-edit-server", 2, &hosts, "", 0, 1040, 760),
            ("connections-replace", 2, &hosts, "", 0, 780, 760),
            ("connect-truenas", 2, &hosts, "", 0, 1040, 760),
            ("edit-truenas", 2, &hosts, "", 0, 1040, 600),
            ("connect-unifi", 2, &hosts, "", 0, 1040, 600),
            ("edit-unifi", 2, &hosts, "", 0, 1040, 760),
            ("general", 3, &hosts, "", 0, 1040, 760),
            ("appearance", 4, &hosts, "", 0, 1040, 900),
            ("about", 5, &hosts, "", 0, 1040, 760),
            ("shares", 7, &hosts, "", 0, 1040, 760),
            ("shares-sorted", 7, &hosts, "", 0, 1040, 1000),
            ("shares-open", 7, &hosts, "", 0, 1040, 1300),
            ("shares-open-small", 7, &hosts, "", 0, 780, 480),
            ("shares-add-people", 7, &hosts, "", 0, 1040, 760),
            ("shares-options", 7, &hosts, "", 0, 1040, 600),
            ("shares-reset", 7, &hosts, "", 0, 1040, 700),
            ("shares-reset-many", 7, &hosts, "", 0, 1040, 700),
            ("shares-select", 7, &hosts, "", 0, 1040, 760),
            ("shares-many", 7, &hosts, "", 0, 1040, 1100),
            ("shares-found", 7, &hosts, "", 0, 1040, 1000),
            ("shares-closing", 7, &hosts, "", 0, 1040, 1300),
            ("shares-add", 7, &hosts, "", 0, 780, 480),
            ("shares-backup", 7, &hosts, "", 0, 1040, 700),
            ("shares-copy", 7, &hosts, "", 0, 1040, 700),
            ("shares-copies", 7, &hosts, "", 0, 1040, 760),
            ("shares-none", 7, &hosts, "", 0, 1040, 480),
            ("backups", 12, &hosts, "", 0, 1040, 1130),
            ("backups-small", 12, &hosts, "", 0, 780, 520),
            ("backups-copy", 12, &hosts, "", 0, 1040, 760),
            ("backups-ended", 12, &hosts, "", 0, 1040, 760),
            ("backups-add", 12, &hosts, "", 0, 1040, 600),
            ("backups-machine", 12, &hosts, "", 0, 1040, 900),
            ("people", 8, &hosts, "", 0, 1040, 900),
            ("people-add", 8, &hosts, "", 0, 1040, 760),
            ("people-person", 8, &hosts, "", 0, 1040, 760),
            ("people-datasets", 8, &hosts, "", 0, 1040, 600),
            ("people-clash", 8, &hosts, "", 0, 1040, 760),
            ("people-group", 8, &hosts, "", 0, 1040, 600),
            ("people-numbers", 8, &hosts, "", 0, 1040, 760),
            ("overview", 10, &hosts, "", 0, 1040, 1300),
            ("overview-dismissed", 10, &hosts, "", 0, 1040, 900),
            ("sheet-dismissed", 10, &hosts, "", 0, 1040, 600),
            ("sheet-proxmox", 0, &hosts, "", 0, 1040, 900),
            ("sheet-hardware", 0, &hosts, "", 0, 1040, 900),
            ("sheet-disk", 0, &hosts, "", 0, 1040, 600),
            ("sheet-number", 0, &hosts, "", 0, 1040, 600),
            ("sheet-host", 0, &hosts, "", 0, 1040, 600),
            ("sheet-snapshots", 0, &hosts, "", 0, 1040, 900),
            ("sheet-app", 0, &hosts, "", 0, 1040, 900),
            ("sheet-truenas", 7, &hosts, "", 0, 1040, 1100),
            ("sheet-older", 7, &hosts, "", 0, 1040, 760),
            ("sheet-weekly", 10, &hosts, "", 0, 1040, 760),
            ("sheet-history", 10, &hosts, "", 0, 1040, 600),
            ("sheet-node", 10, &hosts, "", 0, 1040, 600),
            ("sheet-small", 0, &hosts, "", 0, 780, 600),
            ("updates", 9, &hosts, "", 0, 1040, 760),
            ("new-machine", 0, &hosts, "", 0, 1040, 1650),
            ("new-machine-small", 0, &hosts, "", 0, 780, 600),
            ("new-machine-no-affinity", 0, &hosts, "", 0, 1040, 900),
            ("making", 0, &hosts, "", 0, 1040, 1000),
            ("making-failed", 0, &hosts, "", 0, 1040, 1100),
            ("making-clean-up", 0, &hosts, "", 0, 1040, 1100),
            ("making-done", 0, &hosts, "", 0, 1040, 900),
            ("making-done-no-affinity", 0, &hosts, "", 0, 1040, 1000),
        ] {
            if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
                continue;
            }
            let w = MainWindow::new().unwrap();
            w.global::<Look>().set_icon_font(icon_font.as_str().into());
            view::look(&w.global::<Look>(), &shot.palette(dark), &ICONS[0]);
            w.invoke_set_scheme(dark);
            machines(&w.global::<Machines>(), hosts, name);
            let token = "crawlspace@pve!app-1a2b".to_string();
            w.set_connections(view::connections(&Default::default(), hosts, |id| id == "basement" && matches!(hosts[1].link, Link::Failed(_)), |id| (token.clone(), false, id == "attic")).unwrap_or_default());
            w.set_c_form(match name { "connect-truenas" => 3, "edit-truenas" => 4, "connect-unifi" => 5, "edit-unifi" => 6, _ => 0 });
            if name == "edit-unifi" {
                w.set_u_address("unifi.home.arpa".into());
                w.set_u_user("crawlspace".into());
            }
            w.set_c_address_was("pve1.home.arpa".into());
            if name.starts_with("connections-add") || name.starts_with("connections-edit") || name == "connections-replace" {
                let adding = name.starts_with("connections-add");
                w.set_c_form(if adding { 1 } else { 2 });
                w.set_c_cluster(["connections-add-cluster", "connections-edit", "connections-edit-small"].contains(&name));
                view::renew_hosts(&w, if adding { vec![Default::default(); 2] } else { view::host_lines(&[], Some(&hosts[0])) });
                if !adding {
                    w.set_c_nameless(view::nameless(&hosts[0]).into());
                }
                if !adding {
                    w.set_c_row(w.get_connections().row_data(0).unwrap());
                    w.set_c_name("Attic".into());
                    w.set_c_address("pve1.home.arpa".into());
                    w.set_c_replacing(name == "connections-replace");
                }
            }
            let pattern = Pattern { proxmox: "vm-*-#".into(), dns: "*-#.home.arpa".into() };
            w.set_proxmox_pattern(pattern.proxmox.as_str().into());
            w.set_dns_pattern(pattern.dns.as_str().into());
            w.set_pattern_hint(view::pattern_hint(&pattern).into());
            view::unifi(&w, ["connections", "connections-problem", "connections-small", "edit-unifi", "machine-network", "machine-name-held"].contains(&name).then_some("unifi.home.arpa"), Some(&Ok(())));
            servers(&w, name);
            if name == "machine-mount" {
                let g = w.global::<Servers>();
                g.set_new_shares(view::strings(["Pick a share", "truenas.home.arpa:/mnt/tank/archive", "Another NAS, to type"].into_iter()));
                g.set_new_share(1);
                g.set_name("archive".into());
                g.set_read_only(true);
            }
            if name == "machine-share" {
                let g = w.global::<Servers>();
                g.set_changing("/mnt/old-nas".into());
                g.set_change_now("old-nas.home.arpa:/volume1/video. Not added by Crawlspace".into());
                g.set_choices(view::strings(["The same as now", "truenas.home.arpa:/mnt/tank/videos"].into_iter()));
                g.set_choice(1);
                g.set_compared("1 of the 12 files and folders at the top are missing in the new share: Holidays.".into());
                g.set_compared_bad(true);
            }
            w.global::<Servers>().set_nas("truenas.home.arpa".into());
            if name.starts_with("new-machine") || name.starts_with("making") {
                new_machine(&w.global::<New>(), name);
            }
            if name != "shares-none" && name != "connections-empty" {
                truenas(&w.global::<Shares>(), name);
                copies(&w, name);
                people(&w.global::<People>(), name);
                if name == "updates" {
                    let g = w.global::<Updates>();
                    g.set_ready(true);
                    g.set_status("Version 1.2.4 is available. You have 1.2.3.".into());
                    g.set_notes("\u{2022} The first change\n\u{2022} The second one".into());
                }
            }
            view::appearance_lists(&w);
            view::appearance(&w, &Default::default());
            w.set_demo(true);
            w.set_version(crawlspace::VERSION.into());
            w.set_has_key(true);
            w.set_key_locked(name == "ssh-key");
            w.set_key_imported(name == "ssh-key");
            w.set_key_details("Ed25519, made 30 December 2026. Works on 3 of 4 servers".into());
            w.set_ssh_user("alex".into());
            w.set_time_zone("Europe/Amsterdam".into());
            w.set_packages("curl htop".into());
            w.set_security_updates(true);
            w.set_page(page);
            w.set_addresses(name == "first-addresses");
            if !hosts.is_empty() {
                let n = w.global::<Nav>();
                n.set_problems("3".into());
                n.set_updates("13 updates".into());
                n.set_updates_brief("13".into());
                n.set_apps("1".into());
                n.set_backups("Running".into());
                w.global::<Machines>().set_state(2);
                w.global::<Machines>().set_state_text("3 problems".into());
            }
            if !hosts.is_empty() {
                sheets(&w, hosts, if name == "sheet-small" { "sheet-hardware" } else { name });
            }
            view::first_ips(&w, hosts, &[("attic/pve".to_string(), [192, 168, 1, 11].into()), ("basement/pve".to_string(), [192, 168, 1, 100].into())].into(), |_| false);
            w.set_opened(opened.into());
            let g = w.global::<Machines>();
            g.set_unifi(name == "machine-network" || name == "machine-name-held");
            g.set_fix_ready(true);
            g.set_fix_dns("media-1.home.arpa".into());
            g.set_fix_dns_was("media-1.home.arpa".into());
            g.set_fix_ip("192.168.1.23".into());
            g.set_fix_ip_was("192.168.1.23".into());
            g.set_fix_text("This is what UniFi has for it.".into());
            if name == "machine-name-held" {
                g.set_fix_held(true);
                g.set_fix_text("media-1.home.arpa is the DNS name of media-server-old in UniFi now. A name can only lead to one of them.".into());
            }
            if name == "machines-problem" {
                let place = demo_places().remove(0);
                let n = w.global::<New>();
                view::place(&n, &place, "alex", None);
                n.set_full_name("vm-photos-1".into());
                let plan = view::plan(&n, &place, "alex", "key", &Default::default());
                view::making_row(&g, Some(&Making { image_storage: place.storages[0].name.clone(), plan, server: String::new(), affinity_key: String::new(), by_hand: None, no_affinity: None, no_shares: vec![], no_app: None, vmid: None, done: 1, failed: None }));
                g.set_notice("web, its disks and its entry in UniFi are deleted. Its IP address and DNS name are free again.".into());
                g.set_unfinished(ModelRc::new(VecModel::from(vec![UnfinishedRow { mac: "BC:24:11:00:00:09".into(), name: "vm-wiki-1".into(), details: "BC:24:11:00:00:09, 192.168.1.29, wiki-1.home.arpa".into(), busy: false }])));
            }
            w.set_ask(ask);
            if name == "machine-delete" {
                g.set_remove_name("test-bench".into());
                g.set_remove_text("This deletes test-bench, VM 103 and its disk (scsi0 on local-lvm), for good. Its entry in UniFi goes too: 192.168.1.23, test-bench.home.arpa. Its backups stay. Type test-bench to confirm.".into());
            }
            if name == "edit-unifi" {
                w.set_left_text("UniFi keeps these for machines that none of your Proxmox servers has. If you have a Proxmox server that is not on this page, its machines can be among them.".into());
                w.set_leftovers(ModelRc::new(VecModel::from(vec![LeftoverRow { mac: "bc:24:11:00:00:08".into(), name: "vm-wiki-1".into(), details: "192.168.1.28, wiki-1.home.arpa".into() }])));
            }
            w.show().unwrap();
            w.global::<Look>().set_window_width(width as f32);
            shot.take(w.window(), width, height, dark, name);
        }
        for (name, hosts, opened) in [("tray-panel", &hosts, "attic/101"), ("tray-panel-empty", &vec![], "")] {
            let w = PanelWindow::new().unwrap();
            w.global::<Look>().set_icon_font(icon_font.as_str().into());
            view::look(&w.global::<Look>(), &shot.palette(dark), &ICONS[0]);
            w.invoke_set_scheme(dark);
            view::machines(&w.global::<Machines>(), hosts, known, vec![], &mut Order::new(&arrange::MACHINES));
            w.set_asked(opened.into());
            if !hosts.is_empty() {
                let g = w.global::<Watch>();
                let r = crawlspace::core::nas::demo();
                let mut pools = view::pools("truenas", &r.space, "", &Default::default());
                pools.extend(view::pools("truenas-2", &[crawlspace::core::watch::Space { name: "tank".into(), used: 3110 << 30, total: 3725 << 30 }], "", &Default::default()));
                g.set_pools(ModelRc::new(VecModel::from(pools)));
                g.set_warnings(ModelRc::new(VecModel::from(vec![WarnRow { title: "The Disk of web Is 90% Full".into(), text: "At /, 3 GB of 32 GB are free. Delete files there, or give the machine a larger disk in Proxmox.".into(), key: "x".into(), opens: true }])));
            }
            w.show().unwrap();
            shot.take(w.window(), 384, 560, dark, name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::PointerEventButton;
    use slint::LogicalPosition;

    fn draw() -> Vec<Rgb8Pixel> {
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        win.set_size(PhysicalSize::new(1040, 900));
        let mut px = vec![Rgb8Pixel::default(); 1040 * 900];
        for _ in 0..5 {
            slint::platform::update_timers_and_animations();
            win.request_redraw();
            win.draw_if_needed(|r| {
                r.render(&mut px, 1040);
            });
            std::thread::sleep(Duration::from_millis(60));
        }
        px
    }

    /// What differs on the screen, as the first and the last line of it.
    fn differs(a: &[Rgb8Pixel], b: &[Rgb8Pixel]) -> Option<(usize, usize)> {
        let lines: Vec<usize> = (0..a.len()).filter(|i| a[*i] != b[*i]).map(|i| i / 1040).collect();
        Some((*lines.first()?, *lines.last()?))
    }

    fn click(x: f32, y: f32) {
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        let position = LogicalPosition::new(x, y);
        win.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        win.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    }

    /// Back from a machine leads to where the list was, and what is not saved is asked about.
    #[test]
    fn back_leads_to_the_same_place() {
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        let mut hosts = demo();
        for i in 0..30 {
            hosts[0].reading.machines.push(crawlspace::core::machines::Machine { vmid: 900 + i, name: format!("zebra-{i:02}"), node: "pve".into(), ..Default::default() });
        }
        let w = MainWindow::new().unwrap();
        machines(&w.global::<Machines>(), &hosts, "");
        w.show().unwrap();
        let top = draw();
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        win.dispatch_event(WindowEvent::PointerScrolled { position: LogicalPosition::new(600.0, 400.0), delta_x: 0.0, delta_y: -500.0 });
        win.dispatch_event(WindowEvent::PointerExited);
        let list = draw();
        assert!(differs(&top, &list).is_some(), "the list did not scroll");
        let key = view_key(&w, "zebra-20");
        w.invoke_visit_machine(key.into());
        assert!(differs(&list, &draw()).unwrap().0 < 60);
        w.set_opened(Default::default());
        assert_eq!(differs(&list, &draw()), None);
        // another page of the menu starts at its top
        w.invoke_visit(5);
        draw();
        w.invoke_visit(0);
        assert_eq!(differs(&top, &draw()), None);
        // something typed for a new machine is not lost by a click in the menu
        w.global::<New>().set_open(true);
        w.global::<New>().set_name("photos".into());
        draw();
        w.invoke_visit(5);
        draw();
        assert_eq!((w.get_page(), w.global::<Nav>().get_asking()), (0, true));
        w.global::<Nav>().set_going(5);
        draw();
        assert_eq!((w.get_page(), w.global::<New>().get_open()), (5, false));
    }

    /// What is not saved is listed at the top of a dataset's page, and what the user works on stays
    /// where it is meanwhile.
    #[test]
    fn what_is_not_saved_moves_nothing() {
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        let w = MainWindow::new().unwrap();
        let g = w.global::<Shares>();
        truenas(&g, "shares-open");
        let all = g.get_changes();
        g.set_changes(Default::default());
        w.set_page(7);
        w.show().unwrap();
        // (a page that has just opened stays at its top)
        (draw(), draw());
        // (without the scroll bar, the bar with the buttons, and the Backup row, which waits for Save)
        let middle = || draw().chunks(1040).take(800).skip(210).flat_map(|l| l[260..1000].to_vec()).collect::<Vec<_>>();
        let was = middle();
        g.set_changes(all.clone());
        assert!(middle() == was, "it moved when the list came");
        g.set_changes(Default::default());
        assert!(middle() == was, "it moved when the list went");
    }

    /// Each list has its menu below the mouse, and what is picked there is done.
    #[test]
    fn a_right_click_opens_the_menu() {
        use std::{cell::RefCell, rc::Rc};
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        let w = MainWindow::new().unwrap();
        let g = w.global::<Shares>();
        truenas(&g, "shares");
        machines(&w.global::<Machines>(), &demo(), "");
        let got = Rc::new(RefCell::new(String::new()));
        let to = got.clone();
        g.on_quick(move |_, id, what| *to.borrow_mut() = format!("{id} {what}"));
        w.set_page(7);
        w.show().unwrap();
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        let position = LogicalPosition::new(500.0, 400.0);
        let key = |k: slint::platform::Key| {
            win.dispatch_event(WindowEvent::KeyPressed { text: k.into() });
            win.dispatch_event(WindowEvent::KeyReleased { text: k.into() });
            draw();
        };
        for page in [7, 0] {
            w.set_page(page);
            (draw(), draw());
            win.dispatch_event(WindowEvent::PointerMoved { position });
            let was = draw();
            win.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Right });
            win.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Right });
            let now = draw();
            let (first, last) = differs(&was, &now).expect("no menu");
            // (the row below the mouse changes its color, too)
            assert!(first > 340 && last > 450, "{first} to {last}");
            if page == 7 {
                key(slint::platform::Key::DownArrow);
                key(slint::platform::Key::DownArrow);
                key(slint::platform::Key::Return);
                assert!(got.borrow().ends_with(" Older"), "{}", got.borrow());
            }
        }
    }

    fn view_key(w: &MainWindow, name: &str) -> String {
        let hosts = w.global::<Machines>().get_hosts();
        let found = hosts.iter().find_map(|h| h.machines.iter().find(|m| m.name == name).map(|m| format!("{}/{}", h.whole, m.vmid)));
        found.unwrap()
    }

    /// A machine is open and a name half typed while the servers are read again.
    #[test]
    fn what_is_typed_in_the_list_of_hosts_stays() {
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        let w = MainWindow::new().unwrap();
        let line = |address: &str, state| crate::HostLine { address: address.into(), was: address.into(), state, ..Default::default() };
        let now = |w: &MainWindow| w.get_c_hosts().iter().map(|h| (h.address.to_string(), h.state)).collect::<Vec<_>>();
        view::renew_hosts(&w, vec![line("a.lan", 0)]);
        view::renew_hosts(&w, vec![line("a.lan", 0), line("b.lan", 0)]);
        assert_eq!(now(&w), [("a.lan".into(), 0), ("b.lan".into(), 0)]);
        // the user moves b up and types another name for a, while b goes off and c is found
        w.set_c_hosts(slint::ModelRc::new(slint::VecModel::from(vec![line("b.lan", 0), crate::HostLine { was: "a.lan".into(), ..line("attic.lan", 0) }])));
        w.set_c_hosts_changed(true);
        view::renew_hosts(&w, vec![line("a.lan", 0), line("b.lan", 2), line("c.lan", 0)]);
        assert_eq!(now(&w), [("b.lan".into(), 2), ("attic.lan".into(), 0)]);
    }

    #[test]
    fn a_refresh_moves_nothing() {
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        // a cluster, connected through both hosts, with two machines of one name
        let mut hosts = demo();
        hosts[0].reading.id = "c1".into();
        let other = crawlspace::core::machines::Node { name: "pve2".into(), ..hosts[1].reading.nodes[0].clone() };
        hosts[0].reading.nodes.push(other);
        hosts[0].reading.machines[1].name = "media-server".into();
        hosts[1].reading = hosts[0].reading.clone();
        let w = MainWindow::new().unwrap();
        let m = w.global::<Machines>();
        machines(&m, &hosts, "");
        w.set_opened("c1/101".into());
        w.global::<Servers>().set_inside(5);
        w.show().unwrap();
        let empty = draw();
        // the last text box on the page of the machine is found by clicking down the page
        let mut typed = empty.clone();
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        for y in (90..600).step_by(10) {
            click(900.0, y as f32);
            for c in "wwwwww".chars() {
                win.dispatch_event(WindowEvent::KeyPressed { text: c.into() });
                win.dispatch_event(WindowEvent::KeyReleased { text: c.into() });
            }
            typed = draw();
            if differs(&empty, &typed).is_some_and(|(a, b)| b - a > 5) && w.get_ask() == 0 {
                break;
            }
            w.set_ask(0);
        }
        let changed = differs(&empty, &typed).expect("nothing was typed");
        assert!(changed.1 - changed.0 < 40, "not only a text box changed: {changed:?}");
        // the cursor blinks, so its line is left out of the comparison of single dots below
        let same = |now: &[Rgb8Pixel], what: &str| {
            // (without the menu on the left, which counts the machines)
            let far = |i: &usize| i % 1040 > 260 && now[*i] != typed[*i];
            let n = (0..now.len()).filter(far).count();
            assert!(n < 40, "{what}: {n} dots changed, in lines {:?}", differs(now, &typed));
        };
        machines(&m, &hosts, "");
        same(&draw(), "the same again");
        // the first way to the cluster is lost for a moment, and the second one takes over
        hosts[0].link = Link::Failed("No answer.".into());
        machines(&m, &hosts, "");
        assert_eq!(m.get_hosts().row_data(0).unwrap().id, "basement");
        same(&draw(), "the other host answers");
        // a new machine is no matter of this page
        hosts[1].reading.machines.push(crawlspace::core::machines::Machine { vmid: 900, name: "zebra".into(), node: "pve".into(), ..Default::default() });
        machines(&m, &hosts, "");
        same(&draw(), "a new machine");
    }

    /// A list that is filtered and sorted stays as it is while its machines change.
    #[test]
    fn rows_stay_while_the_user_works_with_them() {
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        let w = MainWindow::new().unwrap();
        let m = w.global::<Machines>();
        let mut hosts = demo();
        let mut o = Order::new(&arrange::MACHINES);
        let plain = |_: &crawlspace::core::machines::Host, _: &crawlspace::core::machines::Machine| view::Known::default();
        let own = || vec![("pi.home.arpa".to_string(), view::own_row(0, "pi", "pi.home.arpa", view::Known { word: Some((1, "1 update".into())), updates: true, ..Default::default() }))];
        let names = |hosts: &[crawlspace::core::machines::Host], o: &mut Order| {
            view::machines(&m, hosts, plain, own(), o);
            view::machines_in_view(&m).iter().map(|r| r.name.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(names(&hosts, &mut o), ["desk", "home-assistant", "media-server", "test-bench", "files", "web", "pi"]);
        o.pick(0, 1);
        o.pick(1, 2);
        assert_eq!(names(&hosts, &mut o), ["desk", "media-server", "home-assistant", "files", "web", "pi"]);
        o.pick(2, 1);
        let running = ["pi", "desk", "media-server", "files", "home-assistant", "web"];
        assert_eq!(names(&hosts, &mut o), running);
        // one that is shut down keeps its place, until the user comes back to the page
        hosts[0].reading.machines[0].running = false;
        assert_eq!(names(&hosts, &mut o), running);
        o.again();
        assert_eq!(names(&hosts, &mut o).len(), 5);
        m.set_find("PI.home".into());
        assert_eq!(names(&hosts, &mut o), ["pi"]);
        // and every machine still has its page
        assert_eq!(m.get_hosts().iter().map(|h| h.machines.row_count()).sum::<usize>(), 6);
        m.set_find("".into());
        o.pick(0, 4);
        assert_eq!(names(&hosts, &mut o), ["pi"]);
    }

    #[test]
    fn datasets_below_other_headings() {
        let _ = slint::platform::set_platform(Box::new(Paper(Instant::now())));
        let w = MainWindow::new().unwrap();
        let g = w.global::<Shares>();
        let r = crawlspace::core::nas::demo();
        let mut o = Order::new(&arrange::SHARES);
        let show = |o: &mut Order| {
            let rows = ["one.lan", "two.lan"].map(|a| view::nas_row(a, Some(&r), "", false, |_, _| Default::default())).to_vec();
            view::nas(&g, rows, o);
            view::datasets_in_view(&g)
        };
        let all = show(&mut o).len();
        assert_eq!(all, 2 * r.datasets.len());
        o.pick(1, 2);
        o.pick(2, 2);
        let sizes: Vec<f32> = show(&mut o).iter().map(|d| d.size).collect();
        assert!(sizes.len() == all && sizes.windows(2).all(|s| s[0] >= s[1]), "{sizes:?}");
        o.pick(0, 1);
        let shared = show(&mut o);
        assert!(shared.iter().all(|d| d.shared && d.details.starts_with("On ")));
        o.pick(0, 2);
        assert_eq!(shared.len() + show(&mut o).len(), all);
        // the servers stay below, with what belongs to them
        assert_eq!(g.get_rows().iter().filter(|n| n.any && n.datasets.row_count() == 0).count(), 2);
    }

    #[test]
    fn lists_change_in_place() {
        let all = view::renew(&ModelRc::default(), vec![(1, 'a'), (2, 'b'), (3, 'c')], |a, b| a.0 == b.0, |_, r| r).unwrap();
        let now = |rows: Vec<(i32, char)>| {
            assert!(view::renew(&all, rows.clone(), |a, b| a.0 == b.0, |_, r| r).is_none());
            assert_eq!(all.iter().collect::<Vec<_>>(), rows);
        };
        now(vec![(1, 'a'), (3, 'x')]);
        now(vec![(5, 'n'), (3, 'x'), (1, 'a'), (6, 'm')]);
        now(vec![(1, 'a'), (6, 'm'), (5, 'n')]);
        now(vec![]);
        now(vec![(7, 'q')]);
    }
}
