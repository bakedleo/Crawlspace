//! What the windows show, made from what the app knows. No Windows calls here: examples/pictures.rs
//! draws the same windows into picture files.

use crate::{ConnectionRow, HostRow, IconTile, Look, MachineRow, Machines, MainWindow, NewWindow, StepRow};
use crawlspace::core::appearance::{Appearance, Palette, ThemeMode};
use crawlspace::core::icon::{icon_style, render_icon, IconStyle, ICONS};
use crawlspace::core::create::{Place, Plan, Setup, System};
use crawlspace::core::machines::{overview, same_as, shown, size, Part, Dot, Host, Link, Progress};
use crawlspace::net::create::Making;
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
        machines: ModelRc::new(VecModel::from(machines.collect::<Vec<_>>())),
        name: p.title.into(),
        summary: p.summary.into(),
        memory: p.memory.into(),
        failed: p.failed,
    }
}

pub fn machines(m: &Machines, hosts: &[Host]) {
    let (dot, text) = overview(hosts);
    m.set_state(dot as i32);
    m.set_state_text(text.into());
    // the same rows stay in place, so that a click or the keyboard focus is not lost
    let rows: Vec<HostRow> = shown(hosts).flat_map(|h| h.parts().into_iter().map(move |p| host_row(h, p))).collect();
    let old = m.get_hosts();
    let same = old.row_count() == rows.len() && old.iter().zip(&rows).all(|(a, b)| a.id == b.id && a.name == b.name && a.machines.iter().map(|m| m.vmid).eq(b.machines.iter().map(|m| m.vmid)));
    if !same {
        m.set_hosts(ModelRc::new(VecModel::from(rows)));
        return;
    }
    for (i, new) in rows.into_iter().enumerate() {
        let was = old.row_data(i).unwrap();
        for (k, r) in new.machines.iter().enumerate() {
            if was.machines.row_data(k).as_ref() != Some(&r) {
                was.machines.set_row_data(k, r);
            }
        }
        let new = HostRow { machines: was.machines.clone(), ..new };
        if new != was {
            old.set_row_data(i, new);
        }
    }
}

/// `more` says of a connection the token's name, whether the server refused it, and whether it
/// lacks the key for processor affinity.
pub fn connections(hosts: &[Host], new_certificate: impl Fn(&str) -> bool, more: impl Fn(&str) -> (String, bool, bool)) -> ModelRc<ConnectionRow> {
    let rows = hosts.iter().map(|h| {
        let (dot, text, problem) = match &h.link {
            Link::Connecting => (Dot::Busy, "Connecting…", ""),
            Link::Connected => (Dot::Good, "Connected", ""),
            Link::Failed(why) => (Dot::Problem, "Not connected", why.as_str()),
        };
        let r = &h.reading;
        let mut details = match (r.version.as_str(), r.nodes.len()) {
            ("", _) => format!("Proxmox at {}", h.address),
            (v, 0 | 1) => format!("Proxmox {v} at {}", h.address),
            (v, n) => format!("Proxmox {v} at {}, with the {n} hosts of cluster {}", h.address, r.cluster),
        };
        if let Some(same) = same_as(hosts, h) {
            details += &format!(". It is the same cluster as {}, so you can remove one of them", same.name);
        } else if h.link == Link::Connected && !r.instead.is_empty() {
            details += &format!(". It does not answer, so Crawlspace uses {}", r.instead);
        }
        let (token_id, bad_token, no_affinity) = more(&h.id);
        let mut todo = String::new();
        if h.link == Link::Connected && same_as(hosts, h).is_none() {
            if !r.lacking.is_empty() {
                todo = format!("Crawlspace may not yet {}.", r.lacking.join(", "));
            }
            if no_affinity {
                todo += if todo.is_empty() { "" } else { " " };
                todo += "Processor affinity is not set up yet.";
            }
        }
        ConnectionRow {
            id: h.id.as_str().into(),
            name: h.name.as_str().into(),
            details: details.into(),
            state: dot as i32,
            state_text: text.into(),
            problem: problem.into(),
            new_certificate: new_certificate(&h.id),
            todo: todo.into(),
            token_id: token_id.into(),
            bad_token,
        }
    });
    ModelRc::new(VecModel::from(rows.collect::<Vec<_>>()))
}

/// The row of UniFi on the Connections page. Without a connection the form is there instead.
pub fn unifi(w: &MainWindow, address: Option<&str>, state: Option<&Result<String, String>>) {
    let (dot, text, details, problem) = match (address, state) {
        (None, _) => (Dot::Good, "", String::new(), ""),
        (Some(a), None) => (Dot::Busy, "Connecting…", format!("UniFi Network at {a}"), ""),
        (Some(a), Some(Ok(v))) => (Dot::Good, "Connected", format!("UniFi Network {v} at {a}"), ""),
        (Some(a), Some(Err(why))) => (Dot::Problem, "Not connected", format!("UniFi Network at {a}"), why.as_str()),
    };
    w.set_unifi(ConnectionRow { details: details.into(), state: dot as i32, state_text: text.into(), problem: problem.into(), ..Default::default() });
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

// ---------------------------------------------------------------- the window for a new machine

/// Offers what the picked server has. (Its place in the list is `w.get_place()`.)
pub fn place(w: &NewWindow, p: &Place, user: &str, storage: Option<&String>) {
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
pub fn place_details(w: &NewWindow, p: &Place, user: &str) {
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
pub fn plan(w: &NewWindow, p: &Place, user: &str, key: &str, setup: &Setup) -> Plan {
    let at = |i: i32| i.max(0) as usize;
    let cores = w.get_cores();
    let picked = cores.iter().enumerate().filter(|(_, on)| *on).map(|(i, _)| i as u32);
    Plan {
        name: w.get_name().trim().into(),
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
        address: w.get_address().trim().into(),
        user: user.into(),
        key: key.into(),
        setup: setup.clone(),
    }
}

/// How far a machine is.
pub fn making(w: &NewWindow, m: &Making, server: &str) {
    let name = &m.plan.name;
    w.set_made_title(match (&m.failed, m.finished()) {
        (Some(_), _) => format!("{name} Is Not Ready"),
        (_, true) => format!("{name} Is Ready"),
        _ => format!("Making {name}"),
    }.into());
    w.set_made_text(match (&m.failed, m.finished()) {
        (Some(_), _) if m.vmid.is_some() => format!("The machine stays on {server} as it is."),
        (Some(_), _) => "Nothing was made yet.".into(),
        (_, true) if m.plan.is_ubuntu() => format!("It is at {}. If its updates need a restart, it is back in a minute.", m.plan.address),
        (_, true) => "Its installer is waiting for you in the console.".into(),
        _ => "You can close this window, but leave Crawlspace running until this is done.".into(),
    }.into());
    let rows = m.plan.steps().into_iter().enumerate().map(|(i, s)| {
        let now = i == m.done;
        let (dot, text) = match (i < m.done, now, m.failed.is_some()) {
            (true, ..) => (Dot::Good, "Done"),
            (_, true, true) => (Dot::Problem, "Problem"),
            (_, true, _) => (Dot::Busy, "Working…"),
            _ => (Dot::Idle, "Waiting"),
        };
        StepRow { title: s.title(&m.plan).into(), hint: if now && m.failed.is_none() { s.hint() } else { "" }.into(), state: dot as i32, state_text: text.into() }
    });
    w.set_steps(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
    w.set_failed(m.failed.as_deref().unwrap_or_default().into());
    w.set_finished(m.finished());
    w.set_can_ssh(m.plan.is_ubuntu());
}
