//! What the windows show, made from what the app knows. No Windows calls here: examples/pictures.rs
//! draws the same windows into picture files.

use crate::{ConnectionRow, HostRow, IconTile, Look, MachineRow, Machines, MainWindow};
use crawlspace::core::appearance::{Appearance, Palette, ThemeMode};
use crawlspace::core::icon::{icon_style, render_icon, IconStyle, ICONS};
use crawlspace::core::machines::{overview, Dot, Host, Link, Progress};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};

pub fn rgb(c: u32) -> slint::Color {
    slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

pub fn icon_image(i: &IconStyle, size: u32) -> Image {
    let px: Vec<u8> = render_icon(i, size, None).iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&px, size, size))
}

pub fn strings(v: impl Iterator<Item = &'static str>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.map(SharedString::from).collect::<Vec<_>>()))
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

fn host_row(h: &Host) -> HostRow {
    let machines = h.reading.machines.iter().map(|m| {
        let (dot, text) = h.state(m);
        MachineRow {
            vmid: m.vmid as i32,
            name: m.name.as_str().into(),
            details: m.details().into(),
            state: dot as i32,
            state_text: text.into(),
            running: m.running,
            usable: h.link == Link::Connected && !h.is_busy(m.vmid),
            ssh: m.can_ssh(),
            problem: match h.note(m.vmid) {
                Some(Progress::Failed(a)) => a.failed_text().into(),
                _ => SharedString::new(),
            },
        }
    });
    HostRow {
        id: h.id.as_str().into(),
        name: h.name.as_str().into(),
        summary: h.summary().into(),
        memory: h.memory_line().into(),
        failed: matches!(h.link, Link::Failed(_)),
        machines: ModelRc::new(VecModel::from(machines.collect::<Vec<_>>())),
    }
}

pub fn machines(m: &Machines, hosts: &[Host]) {
    let (dot, text) = overview(hosts);
    m.set_state(dot as i32);
    m.set_state_text(text.into());
    // the same rows stay in place, so that a click or the keyboard focus is not lost
    let rows: Vec<HostRow> = hosts.iter().map(host_row).collect();
    let old = m.get_hosts();
    let same = old.row_count() == rows.len() && old.iter().zip(&rows).all(|(a, b)| a.id == b.id && a.machines.iter().map(|m| m.vmid).eq(b.machines.iter().map(|m| m.vmid)));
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

pub fn connections(hosts: &[Host], new_certificate: impl Fn(&str) -> bool) -> ModelRc<ConnectionRow> {
    let rows = hosts.iter().map(|h| {
        let (dot, text, problem) = match &h.link {
            Link::Connecting => (Dot::Busy, "Connecting…", ""),
            Link::Connected => (Dot::Good, "Connected", ""),
            Link::Failed(why) => (Dot::Problem, "Not connected", why.as_str()),
        };
        let version = &h.reading.version;
        ConnectionRow {
            id: h.id.as_str().into(),
            name: h.name.as_str().into(),
            details: if version.is_empty() { format!("Proxmox at {}", h.address) } else { format!("Proxmox {version} at {}", h.address) }.into(),
            state: dot as i32,
            state_text: text.into(),
            problem: problem.into(),
            new_certificate: new_certificate(&h.id),
        }
    });
    ModelRc::new(VecModel::from(rows.collect::<Vec<_>>()))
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
