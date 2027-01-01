//! The hardware of a machine, its number and its place, one app, and words that several pages use.

use super::apps::{App, Details, Kind as AppKind, Power, State as AppState};
use super::hardware::{amounts, Certificates, Hardware, Wish, MEMORY, SIZES};
use super::health::since;
use super::machines::{size, Host};
use super::sheet::{day, ic, section, Line, Meter, Sheet, BAD, GOOD, IDLE, LOOK};
use super::watch::Space;
use crate::net::hardware::{Look, Store};

/// "41 of 64 GB", or "310 GB of 1.8 TB" when the units differ.
pub fn of(used: u64, total: u64) -> String {
    let (u, t) = (size(used), size(total));
    match (u.split_once(' '), t.split_once(' ')) {
        (Some((n, a)), Some((_, b))) if a == b => format!("{n} of {t}"),
        _ => format!("{u} of {t}"),
    }
}

pub fn meter(name: impl Into<String>, used: u64, total: u64, limit: u32) -> Meter {
    let s = Space { name: String::new(), used, total };
    Meter { name: name.into(), text: of(used, total), part: if total == 0 { 0.0 } else { (used as f64 / total as f64) as f32 }, bad: s.percent() >= limit }
}

pub fn processor(part: f64, of: Option<u32>) -> Meter {
    let p = (part * 100.0).round().clamp(0.0, 100.0);
    Meter { name: "Processor".into(), text: of.map_or(format!("{p}%"), |n| format!("{p}% of {n}")), part: part as f32, bad: false }
}

/// Without the full stop that a message of Windows has.
pub fn open_end(t: &str) -> String {
    t.trim().trim_end_matches('.').to_string()
}

pub fn count(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}

// ---------------------------------------------------------------- the hardware of a machine

fn gb(n: u64) -> String {
    if n >= 1024 && n % 1024 == 0 { format!("{} TB", n / 1024) } else { format!("{n} GB") }
}

/// The choices for processors on a host with so many.
pub fn cpu_choices(now: u32, host: u32) -> Vec<u32> {
    let most = host.max(now).max(1);
    (1..=most).filter(|n| *n <= 16 || n % 4 == 0 || *n == now || *n == most).collect()
}

/// In MB. What it has is always among them, also when it is no whole number of GB.
pub fn memory_choices(now: u64, host: u64) -> Vec<u64> {
    let most = (host >> 30).max(1);
    let mut all: Vec<u64> = amounts(1, most, &MEMORY).into_iter().map(|g| g * 1024).chain([now]).collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn disk_name(h: &Hardware, slot: &str) -> String {
    format!("Disk {}", h.disks.iter().position(|d| d.slot == slot).unwrap_or(0) + 1)
}

/// `message`: what is wrong with the processors that were typed. `can_pin`: the server lets the
/// app set them.
pub fn hardware(look: &Look, node: &str, vmid: u32, wish: &Wish, memory_used: Option<u64>, drive: Option<&Space>, can_pin: bool, busy: Option<&str>) -> Sheet {
    let h = &look.hardware;
    let working = busy.is_some();
    let cpus = cpu_choices(h.cpus, look.host_cpus);
    let memory = memory_choices(h.memory, look.host_memory);
    let mut l = vec![Line::choice("cpus", ic::CHIP, "Processors", if look.host_cpus > 0 { format!("{node} has {}", look.host_cpus) } else { String::new() }, cpus.iter().map(u32::to_string).collect(), cpus.iter().position(|n| *n == wish.cpus).unwrap_or(0))];
    l.push(Line::typed("affinity", ic::CHIP, "Runs on Processors", if can_pin { format!("Which processors of {node}, such as 0-5. Empty means all") } else { format!("Which processors of {node}. Copy the command on the Connections page and run it again to change this") }, &wish.affinity).off(!can_pin));
    let uses = memory_used.map(|u| format!("It uses {} now", of(u, h.memory << 20)));
    let free = (look.host_free > 0).then(|| format!("{node} has {} free", size(look.host_free)));
    l.push(Line::choice("memory", ic::PULSE, "Memory", uses.into_iter().chain(free).collect::<Vec<_>>().join(". "), memory.iter().map(|m| size(m << 20)).collect(), memory.iter().position(|m| *m == wish.memory).unwrap_or(0)));
    l.push(Line::switch("onboot", ic::POWER, "Start with the Host", "Comes back by itself after a power cut", wish.onboot));
    section(&mut l, "Disks", "");
    for (i, d) in h.disks.iter().enumerate() {
        let used = drive.filter(|_| i == 0).map(|s| format!(", {} used", size(s.used))).unwrap_or_default();
        l.push(Line::row(&format!("disk {}", d.slot), ic::STORAGE, disk_name(h, &d.slot), format!("{} on {}{used}", size(d.size), d.storage)).opens());
    }
    if h.disks.is_empty() {
        l.push(Line::row("no disk", ic::STORAGE, "No Disk", ""));
    }
    section(&mut l, "More", "");
    match h.certificates {
        Certificates::Old => l.push(
            Line::row("certificates", ic::SHIELD, "Secure Boot Certificates", "The old ones. It is off for a moment to get the new ones")
                .state(LOOK, "Old")
                .act("Renew")
                .ask(if h.windows { "Shut it down, renew them, and start it again? Crawlspace can't see whether this Windows uses BitLocker. If it does, pause BitLocker first, or it asks for its recovery key." } else { "Shut it down, renew them, and start it again?" }, "Renew"),
        ),
        Certificates::New => l.push(Line::row("certificates", ic::SHIELD, "Secure Boot Certificates", "The new ones, of 2023").state(GOOD, "Good")),
        Certificates::None => {}
    }
    if !look.hosts.is_empty() {
        let names = look.hosts.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(" or ");
        l.push(Line::row("host", ic::SERVER, "Host", format!("On {node}. It can move to {names}")).opens());
    }
    l.push(Line::row("number", ic::TAG, "VM Number", vmid.to_string()).opens());
    l.iter_mut().for_each(|r| r.off |= working);
    let dirty = *wish != Wish::of(h);
    let restarts = look.running && (wish.cpus != h.cpus || wish.memory != h.memory || wish.affinity != h.affinity);
    Sheet {
        title: "Hardware".into(),
        save: if restarts { "Save and Restart" } else { "Save" }.into(),
        also: if restarts { "Save" } else { "" }.into(),
        save_ready: dirty && !working,
        dirty,
        note: busy.map(String::from).unwrap_or_else(|| if look.running { "Processors and memory count from the next restart.".into() } else { String::new() }),
        lines: l,
        ..Default::default()
    }
}

/// In GB. The first is the size that it has.
pub fn size_choices(now: u64) -> Vec<u64> {
    let have = now.div_ceil(1 << 30);
    std::iter::once(have).chain(SIZES.iter().copied().filter(|g| *g > have)).collect()
}

/// `to`: which size and which storage are picked, 0 as it is.
pub fn disk(look: &Look, slot: &str, to: (usize, usize), ubuntu: bool, busy: Option<&str>) -> Sheet {
    let h = &look.hardware;
    let Some(d) = h.disks.iter().find(|d| d.slot == slot) else { return Sheet { title: "Disk".into(), ..Default::default() } };
    let first = h.disks.first().is_some_and(|f| f.slot == slot);
    let others: Vec<&Store> = look.stores.iter().filter(|s| s.name != d.storage).collect();
    let free = look.stores.iter().find(|s| s.name == d.storage).map(|s| format!(". {} has {} free", s.name, size(s.free))).unwrap_or_default();
    let about = if ubuntu && first { "It can only grow, and Ubuntu uses the new room right away" } else { "It can only grow. Make the partition larger in the machine afterwards" };
    let sizes = size_choices(d.size).into_iter().enumerate().map(|(i, g)| if i == 0 { "As It Is".into() } else { gb(g) }).collect();
    let places = std::iter::once("As It Is".to_string()).chain(others.iter().map(|s| format!("{}, {} free", s.name, size(s.free)))).collect();
    let mut l = vec![Line::choice("size", ic::RESIZE, "Size", format!("{} now. {about}{free}", size(d.size)), sizes, to.0), Line::choice("storage", ic::STORAGE, "Where It Is", format!("On {} now. {}", d.storage, if others.is_empty() { "There is no other storage for disks on this host" } else { "The copy there goes once the new one is complete" }), places, to.1)];
    l.iter_mut().for_each(|r| r.off = busy.is_some());
    let dirty = to != (0, 0);
    Sheet { title: disk_name(h, slot), save: "Save".into(), save_ready: dirty && busy.is_none(), dirty, note: busy.unwrap_or("The machine stays on while its disk grows or moves.").into(), lines: l, ..Default::default() }
}

/// `typed` and what is known of it: None while that is asked.
pub fn number(look: &Look, vmid: u32, typed: &str, free: Option<bool>, busy: Option<&str>) -> Sheet {
    let number = super::create::valid_number(typed).filter(|n| *n != vmid);
    let plan = look.hardware.renumber();
    let about = match (number, free) {
        _ if typed.trim().is_empty() || typed.trim() == vmid.to_string() => format!("{vmid} now"),
        (None, _) => format!("{vmid} now. Type a number from 100 to 999999999"),
        (Some(n), Some(true)) => format!("{vmid} now. {n} is free"),
        (Some(n), Some(false)) => format!("{vmid} now. {n} is taken already"),
        (Some(_), None) => format!("{vmid} now"),
    };
    let mut l = vec![Line::typed("number", ic::TAG, "VM Number", about, typed).off(busy.is_some() || plan.is_err()).bad(free == Some(false) && number.is_some())];
    if let Err(why) = &plan {
        l.push(Line::row("can't", ic::INFO, "Its Number Can’t Change", why).bad(true));
        return Sheet { title: "VM Number".into(), lines: l, ..Default::default() };
    }
    section(&mut l, "What Will Change", "When you press the button, in this order");
    if !look.snapshots.is_empty() {
        let n = look.snapshots.len();
        l.push(Line::row("1", ic::CAMERA, if n == 1 { "Delete Its Snapshot".into() } else { format!("Delete Its {n} Snapshots") }, "Proxmox can’t take them along. Backups stay under the old number"));
    }
    let new = number.map_or("a Machine".to_string(), |n| format!("VM {n}"));
    l.push(Line::row("2", ic::TAG, format!("Make {new} with the Same Settings"), "The same name, MAC address and processors, so its IP address and DNS name stay"));
    l.push(Line::row("3", ic::STORAGE, "Hand Its Disks Over", format!("Nothing is copied. If a step fails, VM {vmid} gets them back")));
    Sheet {
        title: "VM Number".into(),
        save: if look.running { "Shut Down and Change" } else { "Change" }.into(),
        save_ready: number.is_some() && free == Some(true) && busy.is_none(),
        dirty: !typed.trim().is_empty() && typed.trim() != vmid.to_string(),
        note: busy.unwrap_or(if look.running { "It starts again with the new number." } else { "" }).into(),
        lines: l,
        ..Default::default()
    }
}

/// To another host: which host and which storage there are picked.
pub fn move_to(look: &Look, node: &str, to: (usize, usize), busy: Option<&str>) -> Sheet {
    let hosts: Vec<String> = look.hosts.iter().map(|(n, _)| n.clone()).collect();
    let here: Vec<&str> = look.hardware.disks.iter().map(|d| d.storage.as_str()).collect();
    let stores = look.hosts.get(to.0).map(|(_, s)| s.as_slice()).unwrap_or_default();
    // (with the same names over there, each disk can stay where its name says)
    let same = !here.is_empty() && here.iter().all(|h| stores.iter().any(|s| s.name == *h));
    let mut places: Vec<String> = stores.iter().map(|s| format!("{}, {} free", s.name, size(s.free))).collect();
    if same {
        places.insert(0, "The Same as Here".into());
    }
    let none = places.is_empty();
    let mut l = vec![
        Line::choice("to", ic::SERVER, "Host", format!("On {node} now"), hosts, to.0),
        Line::choice("there", ic::STORAGE, "Its Disks", if none { "That host has no storage for disks" } else { "Where they go on that host" }, places, to.1),
    ];
    if look.hardware.raw.contains_key("affinity") {
        l.push(Line::row("affinity", ic::INFO, "Runs on Processors Stays", format!("It keeps the processors {}. Look at Hardware afterwards if the other host has fewer", look.hardware.affinity)));
    }
    l.iter_mut().for_each(|r| r.off = busy.is_some());
    Sheet { title: "Host".into(), save: "Move".into(), save_ready: busy.is_none() && !none && !look.hosts.is_empty(), note: busy.unwrap_or(if look.running { "It stays on while it moves. Its disks are copied, which can take long." } else { "Its disks are copied, which can take long." }).into(), lines: l, ..Default::default() }
}

/// The storage that is picked on that page: None keeps the names.
pub fn move_storage(look: &Look, to: (usize, usize)) -> Option<(String, Option<String>)> {
    let (host, stores) = look.hosts.get(to.0)?;
    let same = !look.hardware.disks.is_empty() && look.hardware.disks.iter().all(|d| stores.iter().any(|s| s.name == d.storage));
    match (same, to.1) {
        (true, 0) => Some((host.clone(), None)),
        (same, i) => Some((host.clone(), Some(stores.get(i - same as usize)?.name.clone()))),
    }
}

pub fn host_name(h: &Host, node: &str) -> String {
    if h.reading.nodes.len() > 1 { node.into() } else { h.name.clone() }
}

// ---------------------------------------------------------------- one app

pub struct OneApp<'a> {
    pub app: &'a App,
    pub details: Option<&'a Details>,
    /// The name of the server in DNS.
    pub host: &'a str,
    /// The name of the server.
    pub server: &'a str,
    /// Its shares: folder, where it is from, and whether it is mounted.
    pub shares: &'a [(String, String, bool)],
    /// The others of its group.
    pub group: &'a [&'a App],
    pub follow: bool,
    pub copied: bool,
    pub busy: Option<&'a str>,
}

/// Dot and word.
fn app_state(a: &App) -> (i32, &'static str) {
    let dot = match a.state {
        AppState::On if !a.sick => GOOD,
        AppState::Failed | AppState::On | AppState::Lost => BAD,
        AppState::Busy => LOOK,
        _ => IDLE,
    };
    (dot, a.state_text())
}

pub fn app_key(a: &App) -> String {
    format!("app {} {}", if a.kind == AppKind::Container { 1 } else { 0 }, a.id)
}

/// The address of its web page. One with several ports gets the lowest that is not for something else.
pub fn web(host: &str, a: &App) -> Option<String> {
    // (21 to 25, 53 and so on never are one)
    let port = a.ports.iter().filter(|p| ![21, 22, 23, 25, 53, 110, 111, 139, 143, 445, 993, 995, 1883, 3306, 5432, 6379, 27017].contains(*p)).min_by_key(|p| (**p == 443, **p))?;
    Some(match port {
        443 => format!("https://{host}"),
        80 => format!("http://{host}"),
        8443 | 9443 => format!("https://{host}:{port}"),
        p => format!("http://{host}:{p}"),
    })
}

pub fn app(o: &OneApp) -> Sheet {
    let a = o.app;
    let container = a.kind == AppKind::Container;
    let none = Details::default();
    let d = o.details.unwrap_or(&none);
    let now = chrono::Utc::now().timestamp();
    let sub = match a.state {
        AppState::On if d.since > 0 && d.since <= now => format!("Running for {}", since((now - d.since) as u64)),
        _ => a.details(),
    };
    let mut power = Line::row("power", ic::POWER, "Power", sub).bad(matches!(a.state, AppState::Failed | AppState::Lost));
    let words: Vec<&str> = a.powers().iter().map(|p: &Power| p.word()).collect();
    power.action = words.first().copied().unwrap_or_default().into();
    power.other = words.get(1).copied().unwrap_or_default().into();
    let mut l = vec![power];
    if let Some(w) = web(o.host, a) {
        l.push(Line::row("web", ic::GLOBE, "Web Page", w.split_once("://").map_or(w.as_str(), |(_, r)| r)).act("Open").first().off(a.state != AppState::On));
    }
    if container && d.made > 0 {
        let yours = format!("Yours is of {}", day(d.made));
        l.push(match d.newer {
            Some(true) => Line::row("image", ic::DOWNLOAD, "A New Version Is There", format!("Of {}. {yours}", a.about)).act("Update").ask("Update it now? It stops for a moment. If the new one does not start, the old one comes back", "Update"),
            Some(false) => Line::row("image", ic::CHECK, "Up to Date", format!("{}. {yours}", a.about)),
            None => Line::row("image", ic::DOWNLOAD, "Version", format!("{}. {yours}. Nobody knows whether there is a newer one", a.about)),
        });
    }
    if !a.vanishes && a.state != AppState::Lost {
        l.push(Line::switch("boot", ic::SERVER, "Start with the Server", "Also after an update or a power cut", a.boot));
    }
    let uses: Vec<&(String, String, bool)> = o.shares.iter().filter(|(at, ..)| d.uses.iter().any(|u| u == at || u.starts_with(&format!("{at}/")))).collect();
    if !uses.is_empty() || !o.group.is_empty() {
        section(&mut l, "What It Uses", "");
        l.extend(uses.iter().map(|(at, from, on)| Line::row(&format!("share {at}"), ic::SHARE, at, from).state(if *on { GOOD } else { BAD }, if *on { "Mounted" } else { "Not mounted" }).opens()));
        l.extend(o.group.iter().map(|g| {
            let (dot, word) = app_state(g);
            Line::row(&app_key(g), if g.kind == AppKind::Container { ic::BOX } else { ic::APPS }, g.name(), g.details()).state(dot, word).opens()
        }));
    }
    l.iter_mut().for_each(|r| r.off |= o.busy.is_some());
    // (it also works while something is done there)
    let after = l.iter().position(|r| r.key == "web").unwrap_or(0) + 1;
    l.insert(after, Line::row("server", ic::SERVER, "Server", o.server).act("Open SSH"));
    section(&mut l, "Log", if o.follow { "New lines appear by themselves" } else { "The last lines that it wrote" });
    let head = l.last_mut().unwrap();
    head.action = if o.follow { "Stop Following" } else { "Follow" }.into();
    head.other = if o.copied { "Copied" } else { "Copy" }.into();
    l.push(Line::log("log", if o.details.is_none() { "Reading…".into() } else if d.log.is_empty() { "It wrote nothing.".to_string() } else { d.log.join("\n") }));
    let (state, word) = app_state(a);
    Sheet { title: a.name().into(), state, state_text: word.into(), note: o.busy.unwrap_or_default().into(), lines: l, ..Default::default() }
}

/// "a, b and c".
pub fn and(all: Vec<String>) -> String {
    match all.split_last() {
        Some((last, more)) if !more.is_empty() => format!("{} and {last}", more.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::hardware::Snapshot;

    fn line<'a>(s: &'a Sheet, key: &str) -> &'a Line {
        s.lines.iter().find(|l| l.key == key).unwrap_or_else(|| panic!("{key} in {:#?}", s.lines.iter().map(|l| &l.key).collect::<Vec<_>>()))
    }

    pub fn look() -> Look {
        Look {
            hardware: Hardware::read(&crate::core::hardware::tests::config()),
            running: true,
            host_cpus: 16,
            host_memory: 64 << 30,
            stores: vec![Store { name: "local-lvm".into(), free: 200 << 30 }, Store { name: "data".into(), free: 2 << 40 }],
            hosts: vec![("basement".into(), vec![Store { name: "fast".into(), free: 1 << 40 }])],
            snapshots: vec![Snapshot { name: "crawlspace-1".into(), at: 5, text: String::new() }, Snapshot { name: "mine".into(), at: 4, text: String::new() }],
            backup_stores: vec!["pbs".into()],
            ..Default::default()
        }
    }

    #[test]
    fn keys_are_there_once() {
        let l = look();
        let w = Wish::of(&l.hardware);
        let all = [
            hardware(&l, "attic", 101, &w, Some(5 << 30), None, true, None),
            disk(&l, "scsi0", (0, 0), true, None),
            number(&l, 101, "110", Some(true), None),
            move_to(&l, "attic", (0, 0), None),
        ];
        for s in all {
            let mut keys: Vec<&String> = s.lines.iter().map(|l| &l.key).collect();
            let n = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), n, "{}", s.title);
        }
    }

    #[test]
    fn an_app_leads_to_its_server() {
        let list = crate::net::ubuntu::demo("alex@media", &Default::default()).apps.unwrap();
        for a in &list {
            let page = app(&OneApp { app: a, details: None, host: "media.lan", server: "media-server", shares: &[], group: &[], follow: false, copied: false, busy: Some("Updating") });
            let row = page.lines.iter().find(|r| r.key == "server").unwrap();
            assert_eq!((row.sub.as_str(), row.action.as_str(), row.off), ("media-server", "Open SSH", false));
            assert!(page.lines[0].off);
        }
    }

    #[test]
    fn save_says_what_happens() {
        let l = look();
        let same = Wish::of(&l.hardware);
        let at = |w: &Wish| {
            let s = hardware(&l, "attic", 101, w, None, None, true, None);
            (s.save, s.also, s.save_ready)
        };
        assert_eq!(at(&same), ("Save".into(), String::new(), false));
        assert_eq!(at(&Wish { onboot: false, ..same.clone() }), ("Save".into(), String::new(), true));
        assert_eq!(at(&Wish { cpus: 6, ..same.clone() }), ("Save and Restart".into(), "Save".into(), true));
        let s = hardware(&l, "attic", 101, &same, None, None, true, None);
        assert_eq!((line(&s, "cpus").choice, line(&s, "memory").choices[line(&s, "memory").choice].as_str()), (3, "8 GB"));
        assert_eq!(size_choices(60 << 30), [60, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 2048, 4096, 8192, 16384]);
        assert_eq!(number(&l, 101, "110", Some(false), None).save_ready, false);
        assert_eq!(line(&number(&l, 101, "110", Some(true), None), "1").title, "Delete Its 2 Snapshots");
        assert_eq!(move_storage(&l, (0, 0)), Some(("basement".into(), Some("fast".into()))));
    }

    #[test]
    fn a_web_page_is_found() {
        let a = |ports: &[u16]| App { kind: AppKind::Container, id: "x".into(), about: String::new(), state: AppState::On, boot: true, why: String::new(), group: String::new(), vanishes: false, sick: false, ports: ports.to_vec() };
        assert_eq!(web("h", &a(&[5432])), None);
        assert_eq!(web("h", &a(&[443, 8080])).as_deref(), Some("http://h:8080"));
        assert_eq!(web("h", &a(&[443])).as_deref(), Some("https://h"));
    }
}
