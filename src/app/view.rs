//! What the windows show, made from what the app knows. No Windows calls here: examples/pictures.rs
//! draws the same windows into picture files.

use crate::{Btn, ChipRow, ConnectionRow, FirstIp, HostLine, HostRow, IconTile, Look, MachineRow, Machines, MainWindow, Meter, NasRow, New, NumberRow, People, PickChoice, PickRow, PoolRow, Shares, SheetLine, SheetPage, StepRow, TabRow, TableCell, TableCol, TableData, TableRow, TileRow, WhoRow};
use crawlspace::core::appearance::{Appearance, Palette, ThemeMode};
use crawlspace::core::icon::{icon_style, render_icon, IconStyle, ICONS};
use crawlspace::core::create::{Place, Plan, Setup, Step, System};
use crawlspace::core::nas::Reading;
use crawlspace::core::pattern::Pattern;
use crawlspace::core::accounts::{self, Account, All};
use crawlspace::core::rights::{Level, Who};
use crawlspace::core::machines::{keys_of, shown, size, used, Dot, Host, Link, Machine, Part};
use crawlspace::core::sheet::{self, Line, Sheet, Show};
use crawlspace::core::table;
use crawlspace::core::settings::Peer;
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

/// For the check box of a heading: there is something below it, and all of it is picked.
pub fn all_picked(mut each: impl Iterator<Item = bool>) -> bool {
    each.next().is_some_and(|first| first && each.all(|p| p))
}

/// Whether the user looks for this, by any part of its name.
pub fn is_found(find: &str, names: &[&str]) -> bool {
    let find = find.trim().to_lowercase();
    find.is_empty() || names.iter().any(|n| n.to_lowercase().contains(&find))
}

/// The same list as before when nothing in it is another, as a list inside a row is compared by
/// where it is.
fn still<T: Clone + PartialEq + 'static>(was: &ModelRc<T>, new: ModelRc<T>) -> ModelRc<T> {
    if was.iter().eq(new.iter()) { was.clone() } else { new }
}

/// The same for rows that hold lists themselves and keep their places.
fn inside<T: Clone + PartialEq + 'static>(was: &ModelRc<T>, new: ModelRc<T>, keep: impl Fn(&T, T) -> T) -> ModelRc<T> {
    if was.row_count() != new.row_count() {
        return new;
    }
    for (i, (w, n)) in was.iter().zip(new.iter()).enumerate() {
        let n = keep(&w, n);
        if n != w {
            was.set_row_data(i, n);
        }
    }
    was.clone()
}

fn list<T: Clone + 'static>(all: impl Iterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(all.collect::<Vec<_>>()))
}

/// `of`: what the button is about, for a screen reader.
fn button(b: &table::Btn, of: &str) -> Btn {
    Btn { text: b.text.as_str().into(), label: format!("{} {of}", b.text).trim_end().into(), primary: b.primary, off: b.off, question: b.question.as_str().into(), yes: b.yes.as_str().into() }
}

fn meters(all: &[sheet::Meter]) -> ModelRc<Meter> {
    list(all.iter().map(|m| Meter { name: m.name.as_str().into(), text: m.text.as_str().into(), part: m.part, bad: m.bad }))
}

fn table_data(t: &table::Table) -> TableData {
    let cell = |r: &table::Row, c: &table::Cell| TableCell {
        text: c.text.as_str().into(),
        icon: c.icon.into(),
        dot: c.dot.unwrap_or(-1),
        dim: c.dim,
        bold: c.bold,
        bad: c.bad,
        part: c.part.unwrap_or(-1.0),
        buttons: list(c.buttons.iter().map(|b| button(b, &r.name))),
        choices: strings(c.choices.iter()),
        choice: c.choice as i32,
        sw: c.switch.map_or(-1, |on| on as i32),
        off: c.off,
    };
    let row = |r: &table::Row| TableRow { key: r.key.as_str().into(), name: r.name.as_str().into(), head: r.head, opens: r.opens, picks: r.picks, picked: r.picked, cells: list(r.cells.iter().map(|c| cell(r, c))) };
    let taken = |wide: bool| t.cols.iter().filter(|c| c.width > 0 && (wide || !c.wide)).map(|c| c.width as f32 + 12.0).sum();
    TableData {
        cols: list(t.cols.iter().map(|c| TableCol { title: c.title.into(), width: c.width as f32, right: c.right, sorts: c.sorts, wide: c.wide })),
        rows: list(t.rows.iter().map(row)),
        titles: t.titles,
        checks: t.checks,
        wraps: t.wraps,
        sort: t.sort as i32,
        down: t.down,
        all: t.all,
        taken: taken(true),
        taken_small: taken(false),
        open: t.cols.iter().filter(|c| c.width == 0).count() as i32,
    }
}

fn sheet_line(l: &Line) -> SheetLine {
    SheetLine {
        show: l.show as i32,
        key: l.key.as_str().into(),
        icon: l.icon.into(),
        title: l.title.as_str().into(),
        sub: l.sub.as_str().into(),
        bad: l.bad,
        state: l.state,
        state_text: l.state_text.as_str().into(),
        action: l.action.as_str().into(),
        question: l.question.as_str().into(),
        yes: l.yes.as_str().into(),
        primary: l.primary,
        other: l.other.as_str().into(),
        opens: l.opens,
        off: l.off,
        choices: strings(l.choices.iter()),
        // (the tiles of a row are as high as the one with most in it)
        choice: if l.show == Show::Tiles { l.tiles.iter().map(|t| t.meters.len()).max().unwrap_or(0) } else { l.choice } as i32,
        on: l.on,
        text: l.text.as_str().into(),
        meters: meters(&l.meters),
        table: l.table.as_deref().map(table_data).unwrap_or_default(),
        chips: list(l.chips.iter().map(|c| ChipRow { title: c.title.as_str().into(), count: c.count as i32, dot: c.dot.unwrap_or(-1), on: c.on })),
        buttons: list(l.buttons.iter().map(|b| button(b, ""))),
        tiles: list(l.tiles.iter().map(|t| TileRow { key: t.key.as_str().into(), icon: t.icon.into(), title: t.title.as_str().into(), sub: t.sub.as_str().into(), state: t.state, state_text: t.state_text.as_str().into(), meters: meters(&t.meters) })),
        picks: list(l.picks.iter().map(|p| PickChoice { name: p.name.into(), choices: strings(p.choices.iter()), choice: p.choice as i32 })),
        ..Default::default()
    }
}

/// Puts the lines into a list. What stays the same is not touched, as the user may be at it. The
/// result is a list to set instead, if there was none.
pub fn lines(old: &ModelRc<SheetLine>, now: &[Line]) -> Option<ModelRc<SheetLine>> {
    let cell = |was: &TableCell, new: TableCell| TableCell { buttons: still(&was.buttons, new.buttons.clone()), choices: still(&was.choices, new.choices.clone()), ..new };
    let row = |was: &TableRow, new: TableRow| TableRow { cells: inside(&was.cells, new.cells.clone(), cell), ..new };
    let table = |was: &TableData, new: TableData| TableData { cols: still(&was.cols, new.cols.clone()), rows: renew(&was.rows, new.rows.iter().collect(), |a, b| a.key == b.key, row).unwrap_or(was.rows.clone()), ..new };
    let tile = |was: &TileRow, new: TileRow| TileRow { meters: still(&was.meters, new.meters.clone()), ..new };
    let pick = |was: &PickChoice, new: PickChoice| PickChoice { choices: still(&was.choices, new.choices.clone()), ..new };
    let keep = |was: &SheetLine, new: SheetLine| SheetLine {
        choices: still(&was.choices, new.choices.clone()),
        meters: inside(&was.meters, new.meters.clone(), |_, m| m),
        table: table(&was.table, new.table.clone()),
        chips: inside(&was.chips, new.chips.clone(), |_, c| c),
        buttons: inside(&was.buttons, new.buttons.clone(), |_, b| b),
        tiles: renew(&was.tiles, new.tiles.iter().collect(), |a, b| a.key == b.key, tile).unwrap_or(was.tiles.clone()),
        picks: inside(&was.picks, new.picks.clone(), pick),
        ..new
    };
    // (wide enough for the widest buttons beside a state, and for the arrow that only some have)
    let beside: Vec<&Line> = now.iter().filter(|l| l.show == Show::Row && !l.state_text.is_empty()).collect();
    let wide = beside.iter().map(|l| [&l.action, &l.other].iter().filter(|t| !t.is_empty()).map(|t| 30 + 7 * t.len() as i32).sum::<i32>()).max().unwrap_or(0);
    let arrow = beside.iter().any(|l| l.opens);
    let block = |i: usize| now.get(i).is_some_and(|l| matches!(l.show, Show::Row | Show::Choice | Show::Switch | Show::Text));
    let one = |(i, l): (usize, &Line)| SheetLine { room: if l.state_text.is_empty() { 0.0 } else { (wide + if arrow && !l.opens { 24 } else { 0 }) as f32 }, top: i == 0 || !block(i - 1), bottom: !block(i + 1), ..sheet_line(l) };
    renew(old, now.iter().enumerate().map(one).collect(), |a, b| a.key == b.key && a.show == b.show, keep)
}

/// The same lists, or the new ones: for a property that holds lines.
pub fn lines_of(old: &ModelRc<SheetLine>, now: &[Line]) -> ModelRc<SheetLine> {
    lines(old, now).unwrap_or(old.clone())
}

pub fn tabs(all: &[sheet::Tab]) -> ModelRc<TabRow> {
    list(all.iter().map(|t| TabRow { title: t.title.as_str().into(), count: t.count.as_str().into(), dot: t.dot.unwrap_or(-1) }))
}

/// A page made of lines. `of`: the page that it was opened from.
pub fn sheet(was: &SheetPage, s: &Sheet, of: &str) -> SheetPage {
    SheetPage {
        of: of.into(),
        title: s.title.as_str().into(),
        state: s.state,
        state_text: s.state_text.as_str().into(),
        buttons: inside(&was.buttons, list(s.buttons.iter().map(|b| button(b, ""))), |_, b| b),
        tabs: inside(&was.tabs, tabs(&s.tabs), |_, t| t),
        tab: s.tab as i32,
        save: s.save.as_str().into(),
        also: s.also.as_str().into(),
        save_ready: s.save_ready,
        dirty: s.dirty,
        note: s.note.as_str().into(),
        message: was.message.clone(),
        lines: lines_of(&was.lines, &s.lines),
    }
}

/// A machine as the panel and its page know it.
pub fn machine_row(h: &Host, m: &Machine) -> MachineRow {
    let (dot, text) = h.state(m);
    MachineRow { host: h.id.as_str().into(), vmid: m.vmid as i32, name: m.name.as_str().into(), state: dot as i32, state_text: text.into(), running: m.running, usable: h.usable(m), ssh: m.can_ssh(), desktop: m.can_desktop(), typed: m.typed.as_ref().map(|(t, _)| t.as_str()).unwrap_or_default().into() }
}

/// The hosts and their machines in the panel.
pub fn machines(m: &Machines, hosts: &[Host]) {
    let host = |h: &Host, p: Part| HostRow { id: h.id.as_str().into(), whole: h.whole().into(), machines: list(p.machines.iter().map(|m| machine_row(h, m))), name: p.title.into(), memory: p.memory.into(), failed: p.failed };
    let rows = shown(hosts).flat_map(|h| h.parts().into_iter().map(|p| host(h, p)).collect::<Vec<_>>()).collect();
    let into = |was: &ModelRc<MachineRow>, new: &ModelRc<MachineRow>| renew(was, new.iter().collect(), |a, b| a.vmid == b.vmid, |_, r| r).unwrap_or(was.clone());
    if let Some(all) = renew(&m.get_hosts(), rows, |a, b| a.whole == b.whole && a.name == b.name, |was, new| HostRow { machines: into(&was.machines, &new.machines), ..new }) {
        m.set_hosts(all);
    }
}

/// A TrueNAS on the Connections page.
pub fn nas_row(address: &str, r: Option<&Reading>, problem: &str, busy: bool) -> NasRow {
    let (dot, text) = match r {
        _ if !problem.is_empty() => (Dot::Problem, "Not connected"),
        _ if busy => (Dot::Busy, if r.is_some() { "Working…" } else { "Connecting…" }),
        None => (Dot::Busy, "Connecting…"),
        Some(_) => (Dot::Good, "Connected"),
    };
    NasRow { address: address.into(), details: r.map_or("TrueNAS".into(), |r| format!("TrueNAS {}", r.version)).into(), state: dot as i32, state_text: text.into(), problem: problem.into(), busy }
}

pub fn nas(g: &Shares, rows: Vec<NasRow>) {
    if let Some(all) = renew(&g.get_rows(), rows, |a, b| a.address == b.address, |_, r| r) {
        g.set_rows(all);
    }
}

/// The pools of one TrueNAS in the panel.
pub fn pools(on: &str, space: &[crawlspace::core::watch::Space], problem: &str, limit: u32) -> Vec<PoolRow> {
    if !problem.is_empty() {
        return vec![PoolRow { name: on.into(), on: "".into(), text: "Not connected".into(), part: -1.0, bad: true }];
    }
    space.iter().map(|s| PoolRow { name: s.name.as_str().into(), on: on.into(), text: format!("{} used", used(s.used, s.total)).into(), part: s.percent() as f32 / 100.0, bad: s.percent() >= limit }).collect()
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
            (v, _) => {
                let order: Vec<&str> = r.ways.iter().filter(|w| !w.foreign).map(|w| if w.node.is_empty() { w.address.as_str() } else { w.node.as_str() }).collect();
                match order[..] {
                    [first, ref rest @ ..] if !rest.is_empty() => format!("Proxmox {v}. Cluster {}, uses {first} first, then {}", r.cluster, listed(rest.iter().copied())),
                    _ => format!("Proxmox {v}. Cluster {} with {}", r.cluster, listed(r.nodes.iter().map(|n| n.name.as_str()))),
                }
            }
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
                todo += "What needs root on the host is missing or from an older version.";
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
/// The hosts of a connection in their order, with what is known of each.
pub fn host_lines(hosts: &[Peer], h: Option<&Host>) -> Vec<HostLine> {
    let live = h.filter(|h| h.link == Link::Connected && !h.reading.ways.is_empty());
    let Some(h) = live else {
        let about = |p: &Peer| if p.name.is_empty() { String::new() } else { format!("{} in Proxmox", p.name) };
        return hosts.iter().map(|p| HostLine { address: p.address.as_str().into(), was: p.address.as_str().into(), about: about(p).into(), ..Default::default() }).collect();
    };
    let line = |w: &crawlspace::core::machines::Way| {
        let node = h.reading.nodes.iter().find(|n| n.name == w.node);
        let (dot, state, about) = match node {
            _ if w.foreign => (Dot::Problem, "Not used", "It is not in this cluster, so Crawlspace never goes on through it. Take it out".to_string()),
            _ if w.used => (Dot::Good, "In use", format!("{} in Proxmox", w.node)),
            Some(n) if n.online => (Dot::Good, "On", format!("{} in Proxmox", w.node)),
            Some(_) => (Dot::Problem, "Off", format!("{} in Proxmox", w.node)),
            None => (Dot::Idle, "Not known", "It has not answered yet. Check the name".into()),
        };
        HostLine { address: w.address.as_str().into(), was: w.address.as_str().into(), about: about.into(), state: dot as i32, state_text: state.into(), member: node.is_some() }
    };
    h.reading.ways.iter().map(line).collect()
}

/// Puts what is new into the list that is open. While the user changes it, only the states change.
pub fn renew_hosts(w: &MainWindow, lines: Vec<HostLine>) {
    let old = w.get_c_hosts();
    if !w.get_c_hosts_changed() && !old.iter().map(|o| o.address).eq(lines.iter().map(|l| l.address.clone())) {
        return w.set_c_hosts(ModelRc::new(VecModel::from(lines)));
    }
    for (i, o) in old.iter().enumerate() {
        if let Some(l) = lines.iter().find(|l| l.address == o.was) {
            let new = HostLine { address: o.address.clone(), ..l.clone() };
            if new != o {
                old.set_row_data(i, new);
            }
        }
    }
}

/// The hosts of a cluster that no way leads to, as DNS does not know them.
pub fn nameless(h: &Host) -> String {
    let r = &h.reading;
    if r.ways.is_empty() { String::new() } else { listed(r.nodes.iter().map(|n| n.name.as_str()).filter(|n| !r.ways.iter().any(|w| w.node == *n))) }
}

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

/// Who is in a group, or the groups of a person, in words, by name.
pub fn members(all: &All) -> impl Fn(&str) -> String {
    let (people, groups) = (accounts::people(all), accounts::groups(all));
    move |name| match (people.iter().find(|p| p.name == name), groups.iter().find(|g| g.name == name)) {
        (Some(p), _) if p.with.is_empty() => p.full_name.clone(),
        (Some(p), _) => format!("In {}", accounts::listed(&p.with)),
        (_, Some(g)) if g.with.is_empty() => "Nobody is in it".into(),
        (_, Some(g)) => accounts::listed(&g.with),
        _ => String::new(),
    }
}

/// Puts the titles over the groups and the people of a list to add from.
pub fn heads(rows: &mut [PickRow]) {
    let mut last = -1;
    for r in rows {
        r.head = if r.kind == last { "" } else if r.kind == 0 { "People" } else { "Groups" }.into();
        last = r.kind;
    }
}

/// Changes a check box in a list to add from, and says how many are on.
pub fn pick(rows: &ModelRc<PickRow>, i: i32, on: bool) -> i32 {
    if let Some(r) = rows.row_data(i.max(0) as usize) {
        rows.set_row_data(i.max(0) as usize, PickRow { on, ..r });
    }
    rows.iter().filter(|r| r.on).count() as i32
}

/// Those with access to a dataset, and those that can get it: groups first. `picked` has everybody
/// with the level that is picked, and `shown` says who is on the page.
pub fn who(all: &All, address: &str, path: &str, picked: &[(Who, String, Level)], shown: impl Fn(&str, Level) -> bool) -> (Vec<WhoRow>, Vec<PickRow>) {
    let here: All = all.iter().filter(|(a, _)| *a == address).map(|(a, r)| (a.clone(), r.clone())).collect();
    let people = accounts::people(&here);
    let acl = here.get(address).and_then(|r| r.acls.get(path));
    let named: Vec<(String, Level)> = picked.iter().map(|(_, n, l)| (n.clone(), *l)).collect();
    let members = members(&here);
    let (mut rows, mut adds) = (vec![], vec![]);
    let (persons, groups): (Vec<_>, Vec<_>) = picked.iter().partition(|p| matches!(p.0, Who::Person(_)));
    for (who, name, level) in groups.into_iter().chain(persons) {
        let kind = !matches!(who, Who::Person(_)) as i32;
        let more = people.iter().find(|p| p.name == *name).filter(|_| kind == 0).and_then(|p| accounts::through(p, &named));
        let by = |more: &(String, Level)| format!("Can {} it already, by {}", if more.1 == Level::Change { "change" } else { "read" }, more.0);
        if shown(name, *level) {
            let details = match (&more, who) {
                (Some((group, l)), Who::Person(u)) if *level != Level::None && acl.is_some_and(|a| a.alone(*u)) => format!("Only this counts here, although {group} may {}", if *l == Level::Change { "read and change" } else { "read" }),
                (Some((group, l)), _) => format!("Can {} it anyway, by {group}", if *l == Level::Change { "change" } else { "read" }),
                _ => members(name),
            };
            rows.push(WhoRow { key: name.as_str().into(), name: name.as_str().into(), details: details.into(), kind, level: *level as i32, by: Default::default() });
        } else {
            adds.push(PickRow { key: name.as_str().into(), head: Default::default(), name: name.as_str().into(), details: more.as_ref().map_or_else(|| members(name), by).into(), kind, on: false });
        }
    }
    heads(&mut adds);
    (rows, adds)
}

/// What a person or a group can open: what it has itself with the level to pick, then what comes by
/// a group. And the datasets that can be added.
pub fn opens(all: &All, a: &Account, person: bool, with: &[String], picked: &BTreeMap<(String, String), Level>) -> (Vec<WhoRow>, Vec<PickRow>) {
    let (mut own, mut by, mut adds) = (vec![], vec![], vec![]);
    for o in accounts::opens(all, a, person, with, |on, path| picked.get(&(on.into(), path.into())).copied()) {
        let key: SharedString = format!("{}|{}", o.on, o.path).into();
        let name: SharedString = accounts::short_name(all, &o.on, &o.path).into();
        let place = format!("On {}", o.on);
        let can = |l: Level| if l == Level::Change { "Read and change" } else { "Read only" };
        if o.own != Level::None || picked.contains_key(&(o.on.clone(), o.path.clone())) {
            let details = match (&o.by, o.fixed) {
                (_, true) => format!("{place}. Its permissions are changed in TrueNAS, or reset on its page"),
                (Some((group, l)), _) => format!("{place}. {} anyway, by {group}", can(*l)),
                _ => place,
            };
            own.push(WhoRow { key, name, details: details.into(), kind: 3, level: o.own as i32, by: if o.fixed { can(o.own).into() } else { Default::default() } });
            continue;
        }
        if let Some((group, l)) = &o.by {
            by.push(WhoRow { key: key.clone(), name: name.clone(), details: format!("{place}. {}", can(*l)).into(), kind: 3, level: *l as i32, by: format!("By {group}").into() });
        }
        if !o.fixed {
            let details = o.by.map_or(place.clone(), |(group, l)| format!("{place}. Can {} it already, by {group}", if l == Level::Change { "change" } else { "read" }));
            adds.push(PickRow { key, head: Default::default(), name, details: details.into(), kind: 3, on: false });
        }
    }
    own.extend(by);
    (own, adds)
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
    w.set_apps(strings(["None".to_string()].into_iter().chain(crawlspace::core::starter::STARTERS.iter().map(|s| s.name.to_string()))));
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
        _ if p.systems().get(w.get_system().max(0) as usize).is_some_and(|s| s.windows().is_some()) => "With Secure Boot and a TPM. You install it in the console".into(),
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
        app: crawlspace::core::starter::STARTERS.get((w.get_app() - 1) as usize),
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
        (_, true) if m.plan.system.windows().is_some() => "Its installer is waiting for you in the console. If it asks to press a key and the time is over, restart the machine and press one.".into(),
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
        let (dot, text) = if s == Step::App && i < m.done && m.no_app.is_some() { (Dot::Problem, "Not installed") } else { (dot, text) };
        StepRow { title: s.title(&m.plan).into(), hint: if now && m.failed.is_none() { s.hint() } else { "" }.into(), state: dot as i32, state_text: text.into() }
    });
    w.set_steps(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
    w.set_failed(m.failed.as_deref().unwrap_or_default().into());
    w.set_by_hand(m.by_hand.as_deref().unwrap_or_default().into());
    w.set_no_shares(m.no_shares.join("\n").into());
    w.set_no_app(m.no_app.as_deref().unwrap_or_default().into());
    w.set_app_name(m.plan.app.map_or("", |a| a.title()).into());
    w.set_app_web(m.plan.app.filter(|_| m.no_app.is_none()).and_then(|a| a.web(&m.plan.dns)).unwrap_or_default().into());
    w.set_no_affinity(m.no_affinity.as_deref().unwrap_or_default().into());
    w.set_finished(m.finished());
    w.set_can_ssh(m.plan.is_ubuntu());
}

