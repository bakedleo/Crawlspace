//! What the windows show, made from what the app knows. No Windows calls here: examples/pictures.rs
//! draws the same windows into picture files.

use crawlspace::core::copies::{Copy, Went};
use crate::{CopyRow, PoolRow, ConnectionRow, DatasetRow, AccountRow, LevelRow, NumberRow, People, RightsRow, NasRow, Shares, FirstIp, HostRow, IconTile, Look, MachineRow, Machines, MainWindow, New, StepRow};
use crawlspace::core::appearance::{Appearance, Palette, ThemeMode};
use crawlspace::core::icon::{icon_style, render_icon, IconStyle, ICONS};
use crawlspace::core::create::{Place, Plan, Setup, Step, System};
use crawlspace::core::nas::{Dataset, Reading};
use crawlspace::core::pattern::Pattern;
use crawlspace::core::accounts::{self, Account, All};
use crawlspace::core::rights::{Level, Who};
use crawlspace::core::machines::{keys_of, overview, shown, size, used, Dot, Host, Link, Part, Progress};
use crawlspace::net::create::Making;
use std::collections::BTreeMap;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};

pub fn rgb(c: u32) -> slint::Color {
    slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

pub fn icon_image(i: &IconStyle, size: u32) -> Image {
    let px: Vec<u8> = render_icon(i, size, None).iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&px, size, size))
}

pub fn strings(v: impl Iterator<Item = impl Into<SharedString>>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.map(Into::into).collect::<Vec<_>>()))
}

/// The colors and the icon of a window.
pub fn look(l: &Look, p: &Palette, icon: &IconStyle) {
    l.set_app_icon(icon_image(icon, 128));
    l.set_dark(p.dark);
    l.set_page(rgb(p.bg));
    l.set_card(rgb(p.card));
    l.set_card_hover(rgb(p.card_hover));
    l.set_card_border(rgb(p.border));
    l.set_nav_hover(rgb(p.hover));
    l.set_line(rgb(p.line));
    l.set_text(rgb(p.text));
    l.set_text_dim(rgb(p.text_dim));
    l.set_text_faint(rgb(p.text_faint));
    l.set_accent(rgb(p.accent));
    l.set_ok(rgb(p.ok));
    l.set_warn(rgb(p.warn));
    l.set_bad(rgb(p.err));
}

/// Buttons, switches and lists take their accent from here. Not public in Slint, so its version
/// is pinned in Cargo.toml.
pub fn set_widget_accent(w: &slint::Window, c: u32) {
    slint::private_unstable_api::re_exports::WindowInner::from_pub(w).context().set_accent_color(rgb(c));
}

fn host_row(h: &Host, p: Part) -> HostRow {
    let machines = p.machines.iter().map(|m| {
        let (dot, text) = h.state(m);
        MachineRow {
            vmid: m.vmid as i32,
            name: m.name.as_str().into(),
            details: m.details().into(),
            state: dot as i32,
            state_text: text.into(),
            running: m.running,
            usable: h.usable(m),
            ssh: m.can_ssh(),
            desktop: m.can_desktop(),
            problem: match h.note(m.vmid) {
                Some(Progress::Failed(a)) => a.failed_text().into(),
                _ => SharedString::new(),
            },
            typed: m.typed.as_ref().map(|(t, _)| t.as_str()).unwrap_or_default().into(),
            about_address: m.about_address().into(),
        }
    });
    HostRow {
        id: h.id.as_str().into(),
        whole: h.whole().into(),
        note: p.note.into(),
        machines: ModelRc::new(VecModel::from(machines.collect::<Vec<_>>())),
        name: p.title.into(),
        ssh: p.ssh.into(),
        summary: p.summary.into(),
        memory: p.memory.into(),
        failed: p.failed,
    }
}

pub fn machines(m: &Machines, hosts: &[Host]) {
    let (dot, text) = overview(hosts);
    m.set_state(dot as i32);
    m.set_state_text(text.into());
    let rows: Vec<HostRow> = shown(hosts).flat_map(|h| h.parts().into_iter().map(move |p| host_row(h, p))).collect();
    let keep = |was: &HostRow, new: HostRow| HostRow { machines: renew(&was.machines, new.machines.iter().collect(), |a, b| a.vmid == b.vmid, |_, r| r).unwrap_or(was.machines.clone()), ..new };
    if let Some(all) = renew(&m.get_hosts(), rows, |a, b| a.whole == b.whole && a.name == b.name, keep) {
        m.set_hosts(all);
    }
}

/// The pools of one TrueNAS in the panel.
pub fn pools(on: &str, space: &[crawlspace::core::watch::Space], problem: &str, w: &crawlspace::core::watch::Warn) -> Vec<PoolRow> {
    if !problem.is_empty() {
        return vec![PoolRow { name: on.into(), on: "".into(), text: "Not connected".into(), part: -1.0, bad: true }];
    }
    space.iter().map(|s| PoolRow { name: s.name.as_str().into(), on: on.into(), text: format!("{} used", used(s.used, s.total)).into(), part: s.percent() as f32 / 100.0, bad: w.space && s.percent() >= w.limit }).collect()
}

/// Brings a list up to date in place. The rows that were there stay the same ones on the screen,
/// wherever others come and go, so that no click, typed text or keyboard focus is lost. `same`
/// says whether two rows are about one thing, and `keep` puts what must stay of the old row into
/// the new one. Gives a list to set in place of `old` if that one can't be changed.
pub fn renew<T: Clone + PartialEq + 'static>(old: &ModelRc<T>, rows: Vec<T>, same: impl Fn(&T, &T) -> bool, keep: impl Fn(&T, T) -> T) -> Option<ModelRc<T>> {
    let Some(list) = old.as_any().downcast_ref::<VecModel<T>>() else {
        return (old.row_count() > 0 || !rows.is_empty()).then(|| ModelRc::new(VecModel::from(rows)));
    };
    for i in (0..list.row_count()).rev() {
        if !list.row_data(i).is_some_and(|o| rows.iter().any(|r| same(&o, r))) {
            list.remove(i);
        }
    }
    for (i, r) in rows.into_iter().enumerate() {
        match (i..list.row_count()).find(|k| list.row_data(*k).is_some_and(|o| same(&o, &r))) {
            Some(k) => {
                let was = list.row_data(k).unwrap();
                let new = keep(&was, r);
                if k != i {
                    list.remove(k);
                    list.insert(i, new);
                } else if new != was {
                    list.set_row_data(i, new);
                }
            }
            None => list.insert(i, r),
        }
    }
    None
}

/// One row for each server or cluster, under the name of its first connection. `more` says of a
/// connection the token's name, whether the server refused it, and whether it lacks the key for
/// processor affinity.
pub fn connections(old: &ModelRc<ConnectionRow>, hosts: &[Host], new_certificate: impl Fn(&str) -> bool, more: impl Fn(&str) -> (String, bool, bool)) -> Option<ModelRc<ConnectionRow>> {
    let row = |now: &Host| {
        let all: Vec<&Host> = hosts.iter().filter(|h| h.whole() == now.whole()).collect();
        // (the one in the settings, and `now` is the one that answers)
        let h = all[0];
        let (dot, text) = match now.link {
            Link::Connecting => (Dot::Busy, "Connecting…"),
            Link::Connected => (Dot::Good, "Connected"),
            Link::Failed(_) => (Dot::Problem, "Not connected"),
        };
        let problem = if let Link::Failed(why) = &h.link { why.as_str() } else { "" };
        let r = &now.reading;
        let mut details = match (r.version.as_str(), r.nodes.len()) {
            ("", _) => format!("Proxmox at {}", h.address),
            (v, 0 | 1) => format!("Proxmox {v} at {}", h.address),
            (v, _) => format!("Proxmox {v}. Cluster {} with {}", r.cluster, listed(r.nodes.iter().map(|n| n.name.as_str()))),
        };
        if now.id != h.id && now.link == Link::Connected {
            details += &format!(". {} does not answer, so Crawlspace uses {}", h.address, now.address);
        } else if now.link == Link::Connected && !r.instead.is_empty() {
            details += &format!(". {} does not answer, so Crawlspace uses {}", h.address, r.instead);
        }
        let (token_id, bad_token, _) = more(&h.id);
        let mut todo = String::new();
        if now.link == Link::Connected {
            if !r.lacking.is_empty() {
                todo = format!("Crawlspace may not yet {}.", r.lacking.join(", "));
            }
            if more(&now.id).2 {
                todo += if todo.is_empty() { "" } else { " " };
                todo += "Processor affinity is not set up yet.";
            }
            if todo.is_empty() && crawlspace::core::settings::is_ip(&h.address) {
                todo = "It is saved with an IP address. Press Set Up and type its DNS name.".into();
            }
        }
        // (not while the other one is what still works)
        let spare = all.get(1).filter(|_| h.link == Link::Connected);
        ConnectionRow {
            id: h.id.as_str().into(),
            name: h.name.as_str().into(),
            details: details.into(),
            state: dot as i32,
            state_text: text.into(),
            problem: problem.into(),
            fix: if problem.is_empty() { "" } else if bad_token { "Replace Token" } else if new_certificate(&h.id) { "Trust New Certificate" } else { "" }.into(),
            todo: todo.into(),
            token_id: token_id.into(),
            bad_token,
            spare: spare.map(|s| s.name.as_str()).unwrap_or_default().into(),
            spare_id: spare.map(|s| s.id.as_str()).unwrap_or_default().into(),
        }
    };
    renew(old, shown(hosts).map(row).collect(), |a, b| a.id == b.id, |_, r| r)
}

/// "a, b and c"
fn listed<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut all: Vec<&str> = names.collect();
    match all.pop() {
        Some(last) if !all.is_empty() => format!("{} and {last}", all.join(", ")),
        last => last.unwrap_or_default().into(),
    }
}

/// The row of UniFi on the Connections page. `details` is empty without a connection.
pub fn unifi(w: &MainWindow, address: Option<&str>, state: Option<&Result<(), String>>) {
    let (dot, text, problem) = match state {
        None => (Dot::Busy, "Connecting…", ""),
        Some(Ok(())) => (Dot::Good, "Connected", ""),
        Some(Err(why)) => (Dot::Problem, "Not connected", why.as_str()),
    };
    let details = address.map(|a| format!("Gateway {a}")).unwrap_or_default();
    w.set_unifi(ConnectionRow { problem: if address.is_some() { problem } else { "" }.into(), details: details.into(), state: dot as i32, state_text: text.into(), ..Default::default() });
}

/// A TrueNAS with its datasets. `mounted` says on how many servers one is.
/// A copy from another TrueNAS.
pub fn copy_row(address: &str, c: &Copy) -> CopyRow {
    let (went, text, details) = c.about(chrono::Local::now());
    let dot = match went {
        Went::Good => Dot::Good,
        Went::Running | Went::Waiting => Dot::Busy,
        Went::Bad => Dot::Problem,
        Went::Off => Dot::Idle,
    };
    CopyRow { key: format!("{address}/{}", c.id).into(), name: c.name().into(), details: details.into(), state: dot as i32, state_text: text.into() }
}

pub fn nas_row(address: &str, r: Option<&Reading>, problem: &str, busy: bool, mounted: impl Fn(&Dataset) -> usize) -> NasRow {
    let (dot, text) = match r {
        _ if !problem.is_empty() => (Dot::Problem, "Not connected"),
        _ if busy => (Dot::Busy, if r.is_some() { "Working…" } else { "Connecting…" }),
        None => (Dot::Busy, "Connecting…"),
        Some(_) => (Dot::Good, "Connected"),
    };
    let row = |r: &Reading, d: &Dataset| {
        let mut details = format!("{}, {}", d.id, size(d.used));
        if d.locked {
            details += ". Locked";
        }
        match mounted(d) {
            0 => {}
            1 => details += ". Mounted on 1 server",
            n => details += &format!(". Mounted on {n} servers"),
        }
        if crawlspace::core::nas::take_over(r, d, "", |_| None).is_some() {
            details += ". Its NFS shares were not made by Crawlspace. Open it to take them over";
        }
        let inside = r.inside(d);
        if !inside.is_empty() {
            details += &format!(". Folders in it are shared too: {}", inside.join(", "));
        }
        DatasetRow { id: d.id.as_str().into(), name: d.name().into(), details: details.into(), smb: r.smb_of(d).is_some_and(|s| s.enabled), nfs: r.is_nfs(d), locked: d.locked || d.path.is_empty(), ..Default::default() }
    };
    let datasets: Vec<DatasetRow> = r.map(|r| r.datasets.iter().map(|d| row(r, d)).collect()).unwrap_or_default();
    NasRow {
        address: address.into(),
        details: r.map_or("TrueNAS".into(), |r| format!("TrueNAS {}{}", r.version, if r.datasets.is_empty() && r.copies.is_empty() { ". It has no dataset yet" } else { "" })).into(),
        state: dot as i32,
        state_text: text.into(),
        problem: problem.into(),
        busy,
        ssh: SharedString::new(),
        datasets: ModelRc::new(VecModel::from(datasets)),
        copies: ModelRc::new(VecModel::from(r.map(|r| r.copies.iter().map(|c| copy_row(address, c)).collect::<Vec<_>>()).unwrap_or_default())),
    }
}

/// The same rows stay in place, so that a switch or a text box is not lost.
pub fn nas(g: &Shares, rows: Vec<NasRow>) {
    let keep = |was: &NasRow, new: NasRow| NasRow { datasets: renew(&was.datasets, new.datasets.iter().collect(), |a, b| a.id == b.id, |_, d| d).unwrap_or(was.datasets.clone()), copies: renew(&was.copies, new.copies.iter().collect(), |a, b| a.key == b.key, |_, c| c).unwrap_or(was.copies.clone()), ..new };
    if let Some(all) = renew(&g.get_rows(), rows, |a, b| a.address == b.address, keep) {
        g.set_rows(all);
    }
}

/// The numbers of deleted people and groups, with what still belongs to them.
pub fn numbers(g: &People, all: &All, files: &BTreeMap<String, Result<Vec<accounts::Files>, String>>, gone: &[i64]) {
    let known: BTreeMap<String, Vec<accounts::Files>> = files.iter().filter_map(|(a, f)| Some((a.clone(), f.clone().ok()?))).collect();
    let waiting: Vec<&str> = all.keys().filter(|a| !files.contains_key(*a)).map(String::as_str).collect();
    let bad: Vec<String> = files.iter().filter_map(|(a, f)| Some(format!("{a} did not say whose files it has, so they are not checked. {}", f.as_ref().err()?))).collect();
    let row = |n: &i64| {
        let used = accounts::still_there(all, &known, *n);
        let details = match &used {
            Some(what) => format!("Still used by {what}"),
            None if !waiting.is_empty() => format!("Asking {}…", waiting.join(" and ")),
            None if !bad.is_empty() => "Not found where Crawlspace could look".into(),
            None => "No file and no permission of a dataset uses it".into(),
        };
        NumberRow { number: *n as i32, details: details.into(), used: used.is_some(), ready: waiting.is_empty() }
    };
    g.set_numbers_problem(bad.join("\n").into());
    if let Some(all) = renew(&g.get_numbers(), gone.iter().map(row).collect(), |a, b| a.number == b.number, |_, r| r) {
        g.set_numbers(all);
    }
}

/// The levels that are picked, for one dataset or, without a path, for a reset. Beside a person
/// is what a group adds to that.
pub fn levels(all: &All, address: &str, path: &str, picked: &[(Option<Who>, String, Level)]) -> Vec<LevelRow> {
    let here: All = all.iter().filter(|(a, _)| path.is_empty() || *a == address).map(|(a, r)| (a.clone(), r.clone())).collect();
    let people = accounts::people(&here);
    let acl = here.get(address).and_then(|r| r.acls.get(path));
    let named: Vec<(String, Level)> = picked.iter().map(|(_, n, l)| (n.clone(), *l)).collect();
    let row = |(who, name, level): &(Option<Who>, String, Level)| {
        let person = people.iter().find(|p| p.name == *name && !matches!(who, Some(Who::Servers(..))));
        let note = person.and_then(|p| accounts::through(p, &named)).map(|(group, more)| {
            let may = if more == Level::Change { "read and change" } else { "read" };
            match who {
                Some(Who::Person(u)) if *level != Level::None && acl.is_some_and(|a| a.alone(*u)) => format!("Only this counts here, although {group} may {may}"),
                _ => format!("Can {may} anyway, through {group}"),
            }
        });
        LevelRow { name: name.as_str().into(), level: *level as i32, person: person.is_some(), note: note.unwrap_or_default().into() }
    };
    picked.iter().map(row).collect()
}

/// The people, the groups, and what these may do in each dataset.
pub fn people(g: &People, all: &All) {
    let mut datasets: Vec<RightsRow> = vec![];
    for (address, r) in all {
        for (i, (path, a)) in r.acls.iter().enumerate() {
            let head = if i == 0 && all.len() > 1 { address.as_str() } else { "" };
            datasets.push(RightsRow { key: format!("{address}|{path}").into(), head: head.into(), name: path.strip_prefix("/mnt/").unwrap_or(path).into(), summary: r.summary(path).into(), editable: a.problem().is_none() });
        }
    }
    let row = |a: &Account, details: String| {
        let differs = a.differs();
        let state = if a.number().is_none() { "Number differs" } else if differs.is_some() && !a.missing.is_empty() { "Missing" } else if differs.is_some() { "Differs" } else { "" };
        AccountRow { name: a.name.as_str().into(), details: differs.map_or(details.clone(), |d| format!("{details}. {d}")).into(), state: if a.admin { "" } else { state }.into() }
    };
    let members = accounts::people(all).into_iter().map(|a| {
        let mut details = if a.with.is_empty() { "In no group".to_string() } else { format!("In {}", a.with.join(", ")) };
        details += if a.smb { ". Signs in to SMB shares" } else { ". Does not sign in to SMB shares" };
        if a.admin {
            details += ". An admin, so everything but the groups is changed in TrueNAS";
        }
        row(&a, details)
    });
    let groups = accounts::groups(all).iter().map(|a| row(a, if a.with.is_empty() { "Nobody is in it".into() } else { a.with.join(", ") })).collect();
    if let Some(all) = renew(&g.get_datasets(), datasets, |a, b| a.key == b.key, |_, r| r) {
        g.set_datasets(all);
    }
    if let Some(all) = renew(&g.get_members(), members.collect(), |a, b| a.name == b.name, |_, r| r) {
        g.set_members(all);
    }
    if let Some(all) = renew(&g.get_groups(), groups, |a, b| a.name == b.name, |_, r| r) {
        g.set_groups(all);
    }
}

/// Shows what the names look like.
pub fn pattern_hint(p: &Pattern) -> String {
    let name = p.new_name("photos", &[]);
    match p.dns_name(&name) {
        Some(dns) if p.problem().is_none() => format!("{name} is {dns}"),
        _ => String::new(),
    }
}

/// The hosts on the General page, filled anew only when there are others than before, so that
/// nobody loses the place where they type. An address that was read meanwhile goes into its row,
/// unless the user typed one (`typed`).
pub fn first_ips(w: &MainWindow, hosts: &[Host], first: &std::collections::BTreeMap<String, std::net::Ipv4Addr>, typed: impl Fn(&str) -> bool) {
    let rows: Vec<FirstIp> = shown(hosts)
        .flat_map(|h| h.reading.nodes.iter().map(move |n| (h, n)))
        .map(|(h, n)| {
            let key = keys_of(hosts, &format!("{}/{}", h.id, n.name)).remove(0);
            FirstIp { title: if h.reading.nodes.len() > 1 { n.name.as_str() } else { h.name.as_str() }.into(), start: first.get(&key).map(|i| i.to_string()).unwrap_or_default().into(), key: key.into() }
        })
        .collect();
    if w.get_page() != 3 || w.get_first_ips().iter().map(|r| r.key).ne(rows.iter().map(|r| r.key.clone())) {
        w.set_first_ips(ModelRc::new(VecModel::from(rows)));
        return;
    }
    let shown = w.get_first_ips();
    for (i, r) in rows.into_iter().enumerate() {
        if !typed(&r.key) && shown.row_data(i).is_some_and(|s| s.start != r.start) {
            shown.set_row_data(i, r);
        }
    }
}

/// The lists on the Appearance page, which never change.
pub fn appearance_lists(w: &MainWindow) {
    w.set_icons(ModelRc::new(VecModel::from(ICONS.iter().map(|i| IconTile { name: i.name.into(), image: icon_image(i, 96) }).collect::<Vec<_>>())));
    w.set_scheme_names(strings(std::iter::once("Windows Accent").chain(ICONS.iter().map(|i| i.name))));
}

pub fn appearance(w: &MainWindow, a: &Appearance) {
    w.set_theme_index(match a.theme {
        ThemeMode::Windows => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    });
    w.set_match_icon(a.match_icon);
    w.set_scheme_index(ICONS.iter().position(|i| i.id == a.scheme).map_or(0, |i| i as i32 + 1));
    let icon = icon_style(&a.icon);
    w.set_icon_index(ICONS.iter().position(|i| i.id == icon.id).unwrap_or(0) as i32);
    w.set_tray_preview(icon_image(icon, (16.0_f32 * w.window().scale_factor()).round() as u32));
}

// ---------------------------------------------------------------- the page for a new machine

/// Offers what the picked server has. (Its place in the list is `w.get_place()`.)
pub fn place(w: &New, p: &Place, user: &str, storage: Option<&String>) {
    w.set_systems(strings(p.systems().iter().map(|s| s.label())));
    w.set_system(0);
    w.set_storages(strings(p.storages.iter().map(|s| format!("{}, {} free", s.name, size(s.free)))));
    w.set_storage(p.storages.iter().position(|s| Some(&s.name) == storage).unwrap_or(0) as i32);
    w.set_networks(strings(p.networks.iter().map(|n| n.label())));
    w.set_network(0);
    let memory = (p.memory >> 30).max(1) as i32;
    w.set_memory_max(memory);
    w.set_memory(w.get_memory().min(memory));
    w.set_cpus_max(p.cpus as i32);
    w.set_cpus(w.get_cpus().min(p.cpus as i32));
    w.set_cpus_hint(format!("{} has {}", p.label, p.cpus).into());
    w.set_cores(ModelRc::new(VecModel::from(vec![false; p.cpus as usize])));
    place_details(w, p, user);
}

/// The lines that depend on the picked system and storage.
pub fn place_details(w: &New, p: &Place, user: &str) {
    let storage = p.storages.get(w.get_storage().max(0) as usize).map_or(0, |s| s.free);
    w.set_place_free(format!("{} memory and {} storage free", size(p.memory_free), size(storage)).into());
    let ubuntu = matches!(p.systems().get(w.get_system().max(0) as usize), Some(System::Ubuntu(_)));
    w.set_ubuntu(ubuntu);
    w.set_system_hint(match (ubuntu, user) {
        (true, "") => "With the standard setup".into(),
        (true, u) => format!("With the standard setup, user {u}").into(),
        _ => "You install it yourself, in the console".into(),
    });
}

/// What the user picked. (`Plan::problem` finds what is missing.)
pub fn plan(w: &New, p: &Place, user: &str, key: &str, setup: &Setup) -> Plan {
    let at = |i: i32| i.max(0) as usize;
    let cores = w.get_cores();
    let picked = cores.iter().enumerate().filter(|(_, on)| *on).map(|(i, _)| i as u32);
    Plan {
        name: w.get_full_name().into(),
        vmid: if w.get_vmid_typed() { crawlspace::core::create::valid_number(w.get_vmid().trim()) } else { None },
        node: p.node.clone(),
        system: p.systems().swap_remove(at(w.get_system()).min(p.systems().len() - 1)),
        storage: p.storages.get(at(w.get_storage())).map(|s| s.name.clone()).unwrap_or_default(),
        qcow2: p.storages.get(at(w.get_storage())).is_some_and(|s| s.files),
        disk_gb: w.get_disk().max(1) as u32,
        memory_gb: w.get_memory().max(1) as u32,
        cpus: w.get_cpus().max(1) as u32,
        affinity: if w.get_affinity() { picked.collect() } else { vec![] },
        network: p.networks.get(at(w.get_network())).cloned().unwrap_or(crawlspace::core::create::Network { bridge: String::new(), vlan: None }),
        mac: w.get_mac().into(),
        dns: w.get_dns().trim().to_lowercase(),
        ip: w.get_ip().trim().into(),
        unifi: w.get_unifi(),
        user: user.into(),
        key: key.into(),
        setup: setup.clone(),
        shares: vec![],
    }
}

/// How far a machine is.
pub fn making(w: &New, m: &Making, server: &str) {
    let name = &m.plan.name;
    w.set_made_title(match (&m.failed, m.finished()) {
        (Some(_), _) => format!("{name} Is Not Ready"),
        (_, true) => format!("{name} Is Ready"),
        _ => format!("Making {name}"),
    }.into());
    w.set_made_text(match (&m.failed, m.finished()) {
        (Some(_), _) if m.vmid.is_some() => format!("The machine stays on {server} as it is."),
        (Some(_), _) => "Nothing was made yet.".into(),
        (_, true) if m.plan.is_ubuntu() => format!("It is at {}. If its updates need a restart, it is back in a minute.", m.plan.dns),
        (_, true) => "Its installer is waiting for you in the console.".into(),
        _ => "You can leave this page, but leave Crawlspace running until this is done.".into(),
    }.into());
    let rows = m.plan.steps().into_iter().enumerate().map(|(i, s)| {
        let now = i == m.done;
        let (dot, text) = match (i < m.done, now, m.failed.is_some()) {
            (true, ..) => (Dot::Good, "Done"),
            (_, true, true) => (Dot::Problem, "Problem"),
            (_, true, _) => (Dot::Busy, "Working…"),
            _ => (Dot::Idle, "Waiting"),
        };
        // (this one was left to the user)
        let (dot, text) = if s == Step::Reserve && i < m.done && m.by_hand.is_some() { (Dot::Problem, "By hand") } else { (dot, text) };
        let (dot, text) = if s == Step::Affinity && i < m.done && m.no_affinity.is_some() { (Dot::Problem, "Not set") } else { (dot, text) };
        let (dot, text) = if s == Step::Shares && i < m.done && !m.no_shares.is_empty() { (Dot::Problem, "Not mounted") } else { (dot, text) };
        StepRow { title: s.title(&m.plan).into(), hint: if now && m.failed.is_none() { s.hint() } else { "" }.into(), state: dot as i32, state_text: text.into() }
    });
    w.set_steps(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
    w.set_failed(m.failed.as_deref().unwrap_or_default().into());
    w.set_by_hand(m.by_hand.as_deref().unwrap_or_default().into());
    w.set_no_shares(m.no_shares.join("\n").into());
    w.set_no_affinity(m.no_affinity.as_deref().unwrap_or_default().into());
    w.set_finished(m.finished());
    w.set_can_ssh(m.plan.is_ubuntu());
}

/// The machine that is being made, in the list of the machines.
pub fn making_row(g: &Machines, m: Option<&Making>) {
    let step = |m: &Making| m.plan.steps().get(m.done).map(|s| s.title(&m.plan)).unwrap_or_default();
    g.set_making(m.map(|m| m.plan.name.as_str()).unwrap_or_default().into());
    g.set_making_text(m.map(|m| if m.failed.is_some() { "It is not ready. Open it to try again or to delete what was made".into() } else { step(m) }).unwrap_or_default().into());
    g.set_making_state(if m.is_some_and(|m| m.failed.is_some()) { Dot::Problem } else { Dot::Busy } as i32);
}
