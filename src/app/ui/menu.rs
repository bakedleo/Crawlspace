//! The pages of the menu and the page of a machine: what they show, and what the clicks on them do.

use super::care::{ask, Which, OWN};
use super::sheets::{At, Click as Press, Task, Who};
use super::*;
use crate::{Servers, Sheets};
use crawlspace::core::apps::{self, Kind, Power};
use crawlspace::core::backups;
use crawlspace::core::board::{self, Overview};
use crawlspace::core::fleet::{self, Update, Updating, Upgrade};
use crawlspace::core::history::About;
use crawlspace::core::pages;
use crawlspace::core::sheet::{ic, section, tab, Line, Sheet, Tab, BAD, GOOD, LOOK};
use crawlspace::core::storage::{self, Keep};
use crawlspace::core::table::{btn, buttons, cell, col, dim, plain, row, state, Btn, Pick, Row};
use crawlspace::core::watch::{Item, Place as Spot, State as Is};
use crawlspace::net::ubuntu::Job;

/// How a list is looked at, or what is picked in it.
pub enum Way {
    /// By the title of a column.
    Sort(String),
    Chip(String),
    Group,
    Pick(String, bool),
    /// Those below a heading, or "" for all.
    All(String, bool),
    None,
}

const STORAGE: [(i32, &str); 3] = [(7, "Datasets"), (19, "Pools and Disks"), (8, "Users and Groups")];
const BACKUPS: [(i32, &str); 2] = [(12, "Datasets"), (20, "Machines")];
const SETTINGS: [(i32, &str); 5] = [(2, "Connections"), (18, "Schedule"), (14, "New Machines"), (15, "Notifications"), (3, "Crawlspace")];

/// The pages that are tabs of the same one.
pub fn group(page: i32) -> &'static [(i32, &'static str)] {
    [&STORAGE[..], &BACKUPS, &SETTINGS].into_iter().find(|g| g.iter().any(|p| p.0 == page)).unwrap_or_default()
}

pub fn title(page: i32) -> &'static str {
    match page {
        0 => "Machines",
        11 => "Apps",
        7 | 8 | 19 => "Storage",
        12 | 20 => "Backups",
        16 => "Updates",
        17 => "Activity",
        2 | 3 | 14 | 15 | 18 => "Settings",
        _ => "Overview",
    }
}

/// What the search knows of the settings: the page, what is there, and other words for it.
const KNOWN: [(i32, &str, &str); 27] = [
    (2, "Proxmox Connections", "host cluster token certificate command"),
    (2, "TrueNAS Connections", "nas api key"),
    (2, "UniFi Connection", "dhcp reservation dns network leftover entries"),
    (18, "Time of Snapshots and Backups", "night hour schedule"),
    (18, "Keep Snapshots and Backups", "days retention schedule"),
    (18, "New Datasets Get", "nightly snapshots default"),
    (18, "New Machines Get", "nightly backup default"),
    (18, "Update Servers Each Week", "weekly updates day time"),
    (18, "Restart When Needed", "weekly updates reboot"),
    (18, "Take a Snapshot First", "updates"),
    (18, "Scrub All Pools", "monthly zfs"),
    (14, "Names", "pattern prefix dns"),
    (14, "First Address", "ip range addresses"),
    (14, "User Name for SSH", "user login"),
    (14, "SSH Key", "public private import bitwarden"),
    (14, "Time Zone", "clock"),
    (14, "Packages", "install apt"),
    (14, "Security Updates", "unattended upgrades automatic"),
    (15, "Notify Me About", "notifications warnings alerts problems"),
    (15, "Low Space From", "full percent limit warnings"),
    (15, "Quiet During Full Screen", "game notifications"),
    (15, "Clear Activity After", "history log"),
    (15, "Dismissed Problems", "warnings ignored show again"),
    (3, "Updates of Crawlspace", "version beta install"),
    (3, "Start with Windows", "autostart"),
    (3, "Theme and Icon", "appearance dark light color"),
    (3, "Save and Load Settings", "file export import move another pc"),
];

/// "app 1 id@@user@host" from a list.
fn which(key: &str) -> Option<Which> {
    let (app, target) = key.rsplit_once("@@")?;
    let mut parts = app.splitn(3, ' ');
    let (Some("app"), Some(kind), Some(id)) = (parts.next(), parts.next(), parts.next()) else { return None };
    Some((target.into(), kind == "1", id.into()))
}

fn kind_of(container: bool) -> Kind {
    if container { Kind::Container } else { Kind::Service }
}

fn split(key: &str) -> Option<(String, String)> {
    key.split_once('/').map(|(a, b)| (a.to_string(), b.to_string()))
}

impl App {
    // ------------------------------------------------------------ lists

    /// How a list is looked at. What `f` calls must not ask for another one.
    fn view<R>(&self, list: &str, f: impl FnOnce(&mut View) -> R) -> R {
        f(self.views.borrow_mut().entry(list.to_string()).or_default())
    }

    fn picked(&self, list: &str) -> Vec<String> {
        self.view(list, |v| v.picked.iter().cloned().collect())
    }

    fn unpick(&self, list: &str) {
        self.view(list, |v| v.picked.clear());
    }

    pub(super) fn on_list(&mut self, list: &str, way: Way) {
        let keep = matches!(way, Way::Sort(_) | Way::Group);
        let saved = self.view(list, |v| {
            match way {
                Way::Sort(t) => v.sort(&t),
                Way::Chip(t) => v.filter(&t),
                Way::Group => v.group(),
                Way::Pick(key, on) => v.pick(&key, on),
                Way::All(below, on) => v.pick_all(Some(below.as_str()).filter(|b| !b.is_empty()), on),
                Way::None => v.picked.clear(),
            }
            v.saved.clone()
        });
        if keep {
            self.settings.lists.insert(list.into(), saved);
            self.save();
        }
        if list == backups::SETS && self.picked(list).len() == 1 {
            // (the bar begins with what the first one has)
            if let Some((nas, id)) = self.picked_sets().first() {
                self.sheets.bulk = (match self.keeps(nas, id) { Keep::Off => 0, Keep::Snapshots => 1, Keep::Backup => 2 }, self.sheets.bulk.1);
            }
        }
        self.show_sheets();
    }

    fn machine_bulk(&self) -> Vec<Btn> {
        let all: Vec<(Who, String, Option<bool>)> = self.picked(fleet::MACHINES).iter().filter_map(|k| self.at_key(k.strip_prefix("machine ")?)).map(|w| (w.clone(), self.label(&w), self.machine_of(&w).map(|m| m.running))).collect();
        let names = |f: &dyn Fn(&Option<bool>) -> bool| all.iter().filter(|a| f(&a.2)).map(|a| a.1.as_str()).collect::<Vec<_>>();
        let on = names(&|r| *r == Some(true));
        let mut out = vec![];
        if all.iter().any(|(w, ..)| self.has_updates(&w.0, w.1)) {
            out.push(btn("Update"));
        }
        if !names(&|r| *r == Some(false)).is_empty() {
            out.push(btn("Start"));
        }
        if let Some(q) = ask("Restart", &names(&|r| *r != Some(false)), "servers") {
            out.push(btn("Restart").ask(q, "Restart"));
        }
        if let Some(q) = ask("Shut down", &on, "servers") {
            out.push(btn("Shut Down").ask(q, "Shut Down"));
        }
        out
    }

    fn app_bulk(&self) -> Vec<Btn> {
        let all: Vec<Which> = self.picked(fleet::APPS).iter().filter_map(|k| which(k)).collect();
        let of = |p: Power| all.iter().filter(|w| self.apps_of(&w.0).is_some_and(|a| a.iter().any(|a| a.kind == kind_of(w.1) && a.id == w.2 && a.powers().contains(&p)))).map(|w| apps::name(&w.2, kind_of(w.1))).collect::<Vec<_>>();
        let mut out = vec![];
        if !of(Power::Start).is_empty() {
            out.push(btn("Start"));
        }
        for (p, word) in [(Power::Restart, "Restart"), (Power::Stop, "Stop")] {
            out.extend(ask(word, &of(p), "apps").map(|q| btn(word).ask(q, word)));
        }
        out
    }

    /// The datasets that are picked on the page Backups.
    fn picked_sets(&self) -> Vec<(String, String)> {
        let of = |key: &String| match key.split_once(' ')? {
            ("set", k) => split(k),
            ("copy", k) => {
                let t = self.copy_at(k)?.1.task?;
                Some((self.origin(&t)?.0.clone(), t.source))
            }
            _ => None,
        };
        self.picked(backups::SETS).iter().filter_map(of).collect()
    }

    fn set_picks(&self) -> (Vec<Pick>, Vec<Btn>) {
        let (keep, place) = self.sheets.bulk;
        let mut picks = vec![Pick { name: "Snapshots and Backup", choices: storage::KEEPS.iter().map(|k| k.to_string()).collect(), choice: keep }];
        let places: Vec<String> = self.all_places().iter().map(|p| format!("To {}", storage::place_text(p))).collect();
        let to = Keep::of(keep) == Keep::Backup;
        let can = !to || !places.is_empty();
        if to && !places.is_empty() {
            picks.push(Pick { name: "Where", choice: place.min(places.len() - 1), choices: places });
        }
        let all = self.picked_sets();
        let ends = all.iter().filter(|(nas, id)| !to && self.copy_of(nas, id).is_some()).map(|(_, id)| id.rsplit('/').next().unwrap_or_default()).collect::<Vec<_>>();
        let mut apply = btn("Apply").first().off(!can || self.nas.is_busy());
        if let Some(q) = ask("End the backup of", &ends, "datasets") {
            apply = apply.ask(format!("{q} The copies stay, and can resume."), "End");
        }
        (picks, vec![apply])
    }

    pub(super) fn on_bulk(&mut self, list: &str, word: &str) {
        let keys = self.picked(list);
        match list {
            fleet::MACHINES => {
                let all: Vec<Who> = keys.iter().filter_map(|k| self.at_key(k.strip_prefix("machine ")?)).collect();
                self.unpick(list);
                match word {
                    "Update" => {
                        let all = all.into_iter().filter(|w| self.has_updates(&w.0, w.1)).collect();
                        self.update_these(all);
                    }
                    _ => all.iter().for_each(|w| self.turn(w, word)),
                }
            }
            fleet::APPS => {
                self.unpick(list);
                if let Some(p) = Power::of(word) {
                    self.power_apps(keys.iter().filter_map(|k| which(k)).collect(), p);
                }
            }
            fleet::UPDATES => {
                self.unpick(list);
                let machines = keys.iter().filter_map(|k| self.at_key(k.strip_prefix("machine ")?)).collect();
                self.update_these(machines);
                for k in keys.iter().filter(|k| !k.starts_with("machine ")) {
                    self.update_one(k);
                }
            }
            board::ACTIVITY => {
                self.unpick(list);
                self.sheets.history.events.retain(|e| !keys.contains(&board::event_key(e)));
                self.save_history();
            }
            storage::DATASETS => {
                let all: Vec<(String, String)> = keys.iter().filter_map(|k| split(k.strip_prefix("dataset ")?)).collect();
                self.unpick(list);
                match word {
                    "Snapshots and Backup" => {
                        let keys = all.iter().map(|(nas, id)| self.copy_of(nas, id).map_or(format!("set {nas}/{id}"), |(on, c)| format!("copy {on}/{}", c.id))).collect();
                        self.view(backups::SETS, |v| (v.picked, v.chip) = (keys, String::new()));
                        self.visit(12);
                    }
                    _ => self.open_datasets(all, word == "Reset Permissions"),
                }
            }
            backups::SETS => {
                if word == "Apply" {
                    let (keep, place) = self.sheets.bulk;
                    let all = self.picked_sets();
                    self.keep_many(all, Keep::of(keep), place);
                }
                self.unpick(list);
            }
            backups::MACHINES => {
                self.unpick(list);
                for who in keys.iter().filter_map(|k| Self::who(k.strip_prefix("vm ")?)) {
                    match word {
                        "Back Up Now" => self.back_up_machine(&format!("{}/{}", who.0, who.1)),
                        "Back Up Each Night" => match self.store_for(&who.0, who.1) {
                            Some(to) => self.start_task(&who, Task::Nightly(Some(to))),
                            None => self.notice("Proxmox has no storage for backups that can be used now.", true),
                        },
                        _ => self.start_task(&who, Task::Nightly(None)),
                    }
                }
            }
            _ => {}
        }
        self.show_sheets();
    }

    /// The name of a machine, also of one that is not on Proxmox.
    fn label(&self, who: &Who) -> String {
        if who.0 == OWN { self.settings.servers.get(who.1 as usize).map(|s| s.name.clone()).unwrap_or_default() } else { self.name_of(who) }
    }

    /// Start, Restart, Shut Down or Force Stop.
    fn turn(&mut self, who: &Who, word: &str) {
        if who.0 == OWN {
            if word == "Restart" {
                self.start_job(&who.0, who.1, Job::Restart);
            }
            return;
        }
        if let Some(i) = ["Start", "Shut Down", "Restart", "Force Stop"].iter().position(|w| *w == word) {
            self.act(who.0.clone(), who.1, i as i32);
        }
    }

    /// The updates of one line on the page Updates.
    fn update_one(&mut self, key: &str) {
        match key.split_once(' ') {
            Some(("machine", k)) => {
                if let Some(who) = self.at_key(k) {
                    self.update_these(vec![who]);
                }
            }
            Some(("node", k)) => {
                if let Some((conn, node)) = split(k) {
                    self.upgrade_node(&conn, &node);
                }
            }
            _ => {
                // (one server updates one app after another)
                if let Some(w) = which(key).filter(|w| !self.sheets.images.contains(&(w.0.clone(), w.2.clone()))) {
                    self.sheets.images.push((w.0, w.2));
                    self.next_images();
                }
            }
        }
    }

    pub(super) fn next_images(&mut self) {
        let mut begun: Vec<String> = vec![];
        for (target, id) in std::mem::take(&mut self.sheets.images) {
            let free = !begun.contains(&target) && self.care.get(&target).is_none_or(|c| !c.is_busy() && c.step().is_none());
            if free {
                begun.push(target.clone());
                self.job_on(&target, Job::AppUpdate(id));
            } else {
                self.sheets.images.push((target, id));
            }
        }
    }

    // ------------------------------------------------------------ what the pages show

    /// The warnings that the user did not dismiss.
    fn open_items(&self) -> Vec<Item> {
        self.items().into_iter().filter(|i| i.state == Is::Bad && !self.is_dismissed(&i.key)).collect()
    }

    /// The state above the menu, and the numbers beside its entries.
    pub(super) fn show_menu(&self) {
        let items = self.open_items();
        match machines::overview(&self.hosts) {
            _ if !items.is_empty() => tray::set_status(machines::Dot::Problem, &board::well(items.len())),
            (dot, text) => tray::set_status(dot, &text),
        }
        let none = self.hosts.is_empty() && self.nas.list.is_empty();
        // (the window and the panel of the tray each have their own)
        for m in self.main.iter().map(|w| w.global::<Machines>()).chain(self.panel.iter().map(|w| w.global::<Machines>())) {
            m.set_state(if none { 3 } else if items.is_empty() { GOOD } else { BAD });
            m.set_state_text(if none { "No server yet".into() } else { board::well(items.len()) }.into());
        }
        let Some(w) = &self.main else { return };
        let g = w.global::<Nav>();
        let text = |n: usize| SharedString::from(if n > 0 { n.to_string() } else { String::new() });
        let of = |f: fn(&Spot) -> bool| text(items.iter().filter(|i| f(&i.place)).count());
        g.set_problems(text(items.len()));
        g.set_apps(of(|p| matches!(p, Spot::App(..))));
        g.set_storage(of(|p| matches!(p, Spot::Nas(_))));
        let bad = self.bad_backups();
        let running = if bad.0 + bad.1 == 0 { self.backup_runs().len() } else { 0 };
        g.set_backups(text(bad.0 + bad.1 + running));
        g.set_backups_bad(bad.0 + bad.1 > 0);
        g.set_updates(text(self.updates().iter().filter(|u| u.updates > Some(0) || u.newer).count()));
        let page = w.get_page();
        let tabs = self.tabs_of(page);
        if let Some(all) = view::renew(&g.get_tabs(), { use slint::Model; view::tabs(&tabs).iter().collect() }, |a, b| a.title == b.title, |_, t| t) {
            g.set_tabs(all);
        }
        g.set_tab(group(page).iter().position(|p| p.0 == page).unwrap_or(0) as i32);
    }

    /// Of datasets and of machines.
    fn bad_backups(&self) -> (usize, usize) {
        let all = self.open_items();
        let of = |f: fn(&Spot) -> bool| all.iter().filter(|i| f(&i.place)).count();
        (of(|p| matches!(p, Spot::Copy(_))), of(|p| matches!(p, Spot::Backup(_))))
    }

    fn tabs_of(&self, page: i32) -> Vec<Tab> {
        let bad = if matches!(page, 12 | 20) { self.bad_backups() } else { (0, 0) };
        let count = |p: i32| match p {
            12 => bad.0,
            20 => bad.1,
            _ => 0,
        };
        group(page).iter().map(|(p, t)| tab(t, count(*p), (count(*p) > 0).then_some(BAD))).collect()
    }

    /// The page of the menu, or that of the machine that is open.
    pub(super) fn show_page(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Sheets>();
        let (page, opened) = (w.get_page(), if w.get_page() == 0 { w.get_opened() } else { Default::default() });
        // (a part of the page of a dataset)
        if let Some((nas, id)) = self.nas.opened_dataset() {
            let lines = match self.sheets.set_tab {
                1 => self.kept_lines(&nas, &id),
                2 => self.manage_lines(&nas, &id),
                _ => vec![],
            };
            let key = format!("{nas}/{id} {}", self.sheets.set_tab);
            let same = *self.sheets.part.borrow() == key;
            let was = if same { g.get_part() } else { Default::default() };
            g.set_part(view::lines_of(&was, &lines));
            self.sheets.part.replace(key);
        }
        if !g.get_find().is_empty() {
            let now = self.found(&g.get_find());
            g.set_found(view::sheet(&g.get_found(), &now, ""));
        }
        let (key, now) = match self.machine_page(&opened) {
            Some(s) => (format!("{opened} {}", self.sheets.machine_tab), s),
            None if matches!(page, 2 | 3 | 14) => return,
            None => (page.to_string(), Sheet { title: title(page).into(), tabs: self.tabs_of(page), tab: group(page).iter().position(|p| p.0 == page).unwrap_or(0), ..self.page(page) }),
        };
        if let Some((h, m)) = self.at_key(&opened).and_then(|(id, vmid)| self.hosts.iter().find(|h| h.id == id).and_then(|h| Some((h, h.machine(vmid)?)))) {
            let (g, row) = (w.global::<Machines>(), view::machine_row(h, m));
            if g.get_now() != row {
                g.set_now(row);
            }
        }
        let new = *self.sheets.menu.borrow() != key;
        let was = if new { Default::default() } else { g.get_menu() };
        let of: String = match w.get_came_from() {
            _ if opened.is_empty() => String::new(),
            c if c.is_empty() => "Machines".into(),
            c => c.into(),
        };
        g.set_menu(view::sheet(&was, &now, &of));
        if new {
            self.sheets.menu.replace(key);
            self.sheets.turn.set(self.sheets.turn.get() + 1);
            g.set_turn(self.sheets.turn.get());
        }
    }

    fn page(&self, page: i32) -> Sheet {
        let limit = self.settings.warn.limit;
        match page {
            0 => self.machines_page(limit),
            11 => {
                let servers = self.servers();
                let all: Vec<fleet::Seen> = servers.iter().flat_map(|s| self.seen_apps(s)).collect();
                let away: Vec<fleet::Away> = servers.iter().filter(|s| self.apps_of(&s.target).is_none()).map(|s| self.away(s)).collect();
                let bulk = self.app_bulk();
                Sheet { buttons: vec![btn("Add App").first().off(self.hosts.is_empty())], lines: self.view(fleet::APPS, |v| fleet::apps(&all, &away, bulk, v)), ..Default::default() }
            }
            16 => {
                let (all, up) = (self.updates(), self.upgrades());
                let w = &self.settings.weekly;
                let waits = servers_with(&all);
                let buttons = vec![btn(if w.on { w.when() } else { "Update Each Week".into() }), btn("Update All").first().off(waits == 0)];
                Sheet { buttons, lines: self.view(fleet::UPDATES, |v| fleet::updates(&all, &up, vec![btn("Update").first()], v)), ..Default::default() }
            }
            17 => {
                let (running, h) = (self.running_rows(), &self.sheets.history);
                let clear = btn("Clear").ask("Clear the list of finished work? What was done stays done.", "Clear").off(h.events.is_empty());
                Sheet { buttons: vec![btn("Open Logs Folder"), clear], lines: self.view(board::ACTIVITY, |v| board::activity(running, h, v)), ..Default::default() }
            }
            7 => self.datasets_page(limit),
            19 => Sheet { lines: self.pool_lines(limit), ..Default::default() },
            8 => self.people_page(),
            12 | 20 => self.backups_sheet(page == 12),
            18 => self.schedule_page(),
            15 => self.notifications_page(),
            _ => {
                let items: Vec<Item> = self.open_items();
                let busy = self.solving(&items);
                let nas: Vec<_> = self.nas.list.iter().map(|(a, o)| {
                    let r = o.reading.as_ref();
                    (a.clone(), super::watch::short(a).to_string(), r.map(|r| r.version.clone()).unwrap_or_default(), r.map(|r| r.space.clone()).unwrap_or_default(), o.problem.clone())
                }).collect();
                board::overview(&Overview { running: self.running_rows(), items: &items, busy: &busy, hosts: machines::shown(&self.hosts).collect(), nas: &nas, limit })
            }
        }
    }

    /// The warnings that something is done about now.
    fn solving(&self, items: &[Item]) -> Vec<String> {
        let busy = |place: &str| self.target_at(place).and_then(|t| self.care.get(&t)).is_some_and(|c| c.step().is_some());
        items.iter().filter(|i| matches!(&i.place, Spot::Machine(p) | Spot::App(p, ..) if busy(p))).map(|i| i.key.clone()).collect()
    }

    /// What runs now: a machine that is made, and backups.
    fn running_rows(&self) -> Vec<Row> {
        let mut out = vec![];
        if let Some(m) = self.making.as_ref().filter(|m| m.running()) {
            out.push(row("making", &m.plan.name, vec![cell(format!("Adding {}", m.plan.name)).icon(ic::DESKTOP), state(LOOK, self.making_step(m)), dim(""), buttons([btn("Open")])]).opens());
        }
        out.extend(self.backup_runs());
        out
    }

    fn making_step(&self, m: &Making) -> String {
        format!("Step {} of {}", (m.done + 1).min(m.plan.steps().len()), m.plan.steps().len())
    }

    fn machines_page(&self, limit: u32) -> Sheet {
        let mut l = vec![];
        if let Some(m) = self.making.as_ref().filter(|m| !m.finished()) {
            let text = if m.failed.is_some() { "It stopped. Open it to go on or to clean up".into() } else { self.making_step(m) };
            l.push(Line::row("making", ic::DESKTOP, format!("Adding {}", m.plan.name), text).bad(m.failed.is_some()).opens());
        }
        for (mac, name, details, busy) in self.unfinished() {
            let mut r = Line::row(&format!("unfinished {mac}"), ic::WARNING, format!("{name} Was Not Finished"), if busy { "Cleaning up…".into() } else { details }).act("Clean Up").ask(format!("Delete what there is of {name}, with its disks and its entry in UniFi?"), "Clean Up").other("Keep").off(busy);
            r.bad = false;
            l.push(r);
        }
        if !l.is_empty() {
            l.push(Line::gap("above machines"));
        }
        let hosts: Vec<&Host> = machines::shown(&self.hosts).collect();
        let own: Vec<fleet::Own> = self.settings.servers.iter().map(|s| fleet::Own { name: s.name.clone(), address: s.address.clone() }).collect();
        let bulk = self.machine_bulk();
        l.extend(self.view(fleet::MACHINES, |v| fleet::machines(&hosts, &own, &|k| self.known(k), limit, bulk, v)));
        let mut b = vec![btn("Add Machine").first().off(self.hosts.is_empty()), btn("Add Server")];
        if self.has_old() {
            b.push(btn("Old Shares"));
        }
        Sheet { buttons: b, lines: l, ..Default::default() }
    }

    fn updates(&self) -> Vec<Update> {
        let mut out = vec![];
        for s in self.servers() {
            let place = self.place_of(&s);
            let k = self.known(&place);
            let c = self.care.get(&s.target);
            let r = c.and_then(|c| c.report());
            let last = self.sheets.history.latest(usize::MAX).find(|e| e.about == About::Updates && e.on == s.name && !e.failed).map_or(0, |e| e.at).max(r.and_then(|r| r.last.as_ref()).map_or(0, |w| w.end));
            out.push(Update {
                key: format!("machine {place}"),
                icon: ic::DESKTOP,
                system: k.system,
                updates: r.and_then(|r| r.updates),
                security: r.map_or(0, |r| r.security),
                restart: k.restart,
                newer: false,
                last,
                weekly: self.settings.weekly.on.then(|| self.settings.weekly.takes(&s.target)),
                busy: k.busy,
                problem: !k.problem.is_empty(),
                name: s.name.clone(),
            });
            for a in c.filter(|_| r.is_some()).into_iter().flat_map(|_| self.seen_apps(&s)).filter(|a| a.newer) {
                let waits = self.sheets.images.iter().any(|(t, id)| *t == s.target && *id == a.app.id);
                out.push(Update { key: fleet::seen_key(a.at, a.app), icon: ic::BOX, name: a.app.name().to_string(), system: format!("On {}", s.name), updates: None, security: 0, restart: false, newer: true, last: 0, weekly: None, busy: a.now.map(String::from).or(waits.then(|| "Waiting…".into())), problem: false });
            }
        }
        for h in machines::shown(&self.hosts) {
            for n in h.reading.nodes.iter().filter(|n| n.online) {
                let known = self.sheets.nodes.get(&(h.id.clone(), n.name.clone()));
                let all = known.and_then(|k| k.packages.as_ref()).and_then(|p| p.as_ref().ok());
                let label = pages::host_name(h, &n.name);
                let last = self.sheets.history.latest(usize::MAX).find(|e| e.title == "Updated Proxmox" && e.on == label && !e.failed).map_or(0, |e| e.at);
                out.push(Update { key: format!("node {}/{}", h.id, n.name), icon: ic::SERVER, name: label, system: format!("Proxmox {}", h.reading.version), updates: all.map(|p| p.0.len() as u32), security: 0, restart: all.is_some_and(|p| p.1), newer: false, last, weekly: None, busy: known.is_some_and(|k| k.busy).then(|| "Updating…".into()), problem: false });
            }
        }
        out
    }

    fn upgrades(&self) -> Vec<Upgrade> {
        let mut out: Vec<Upgrade> = vec![];
        for s in self.servers() {
            let c = self.care.get(&s.target);
            let Some(r) = c.and_then(|c| c.report()).filter(|r| !r.next.is_empty()) else { continue };
            let snapshot = (s.id != OWN).then_some(!self.settings.no_snapshots);
            // (each by itself, as it takes long and can go wrong)
            out.push(Upgrade { key: format!("release {}", self.place_of(&s)), icon: ic::DOWNLOAD, title: format!("Ubuntu {}", r.next), names: vec![s.name.clone()], button: "Upgrade", question: format!("Upgrade {} to Ubuntu {}? {}", s.name, r.next, r.about_next(snapshot)), busy: c.is_some_and(|c| c.is_busy()) });
        }
        let old: Vec<&Who> = self.sheets.old.keys().filter(|w| self.machine_of(w).is_some()).collect();
        if !old.is_empty() {
            let names: Vec<String> = old.iter().map(|w| self.name_of(w)).collect();
            let windows = self.sheets.old.values().any(|w| *w);
            let mut question = format!("Shut {} down{}, renew the certificates, and start {} again?", if names.len() == 1 { names[0].clone() } else { "them".into() }, if names.len() == 1 { "" } else { " one after another" }, if names.len() == 1 { "it" } else { "them" });
            if windows {
                question += " If a Windows among them uses BitLocker, pause BitLocker first, or it asks for its recovery key.";
            }
            out.push(Upgrade { key: "certificates".into(), icon: ic::KEY, title: "New Secure Boot Certificates".into(), names, button: "Renew", question, busy: !self.sheets.renewing.is_empty() });
        }
        out
    }

    fn nas_of(&self) -> Vec<storage::Nas<'_>> {
        self.nas.list.iter().map(|(a, o)| storage::Nas { address: a, reading: o.reading.as_ref(), problem: &o.problem, busy: o.busy }).collect()
    }

    fn datasets_page(&self, limit: u32) -> Sheet {
        let mut l = vec![];
        if let Some(text) = self.interrupted() {
            let mut r = Line::row("interrupted", ic::WARNING, "A Change Was Interrupted", text).act("Put Back").first().other("Leave It").off(self.nas.is_busy());
            r.bad = true;
            l.extend([r, Line::gap("below interrupted")]);
        }
        let (nas, all) = (self.nas_of(), self.set_rows());
        if nas.is_empty() {
            l.push(Line::row("no nas", ic::STORAGE, "No TrueNAS Yet", "Connect one, and its datasets appear here").act("Connections").first());
            return Sheet { lines: l, ..Default::default() };
        }
        let picked: Vec<(String, String)> = self.picked(storage::DATASETS).iter().filter_map(|k| split(k.strip_prefix("dataset ")?)).collect();
        let bulk = self.set_bulk(&picked).into_iter().map(btn).collect();
        l.extend(self.view(storage::DATASETS, |v| storage::datasets(&nas, &all, limit, bulk, v)));
        Sheet { buttons: vec![btn("Add Dataset").first()], lines: l, ..Default::default() }
    }

    fn pool_lines(&self, limit: u32) -> Vec<Line> {
        let none = Default::default();
        let quiet = self.dismissed_items();
        let all: Vec<storage::Machine> = self.nas_of().into_iter().map(|nas| storage::Machine {
            temps: self.sheets.temps.get(nas.address).unwrap_or(&none),
            ssh: self.ssh_word(nas.address),
            busy: self.sheets.pressed.iter().filter(|p| p.0 == nas.address).map(|p| p.1.clone()).collect(),
            quiet: quiet.iter().filter(|(i, _)| matches!(&i.place, Spot::Nas(a) if a == nas.address)).cloned().collect(),
            nas,
        }).collect();
        if all.is_empty() {
            return vec![Line::row("no nas", ic::STORAGE, "No TrueNAS Yet", "Connect one, and its pools appear here").act("Connections").first()];
        }
        storage::pools(&all, limit)
    }

    fn people_page(&self) -> Sheet {
        let p = &self.people;
        if self.nas.list.is_empty() {
            return Sheet { lines: vec![Line::row("no nas", ic::PEOPLE, "No TrueNAS Yet", "Connect one, and its users and groups appear here").act("Connections").first()], ..Default::default() };
        }
        let mut l: Vec<Line> = p.problems.iter().map(|(a, why)| Line::row(&format!("lost {a}"), ic::WARNING, format!("{} Did Not Answer", super::watch::short(a)), format!("{why} Changes on this page don’t reach it until it answers")).bad(true)).collect();
        if !l.is_empty() {
            l.push(Line::gap("below lost"));
        }
        if !p.all.is_empty() || p.problems.is_empty() {
            l.extend(storage::people(&p.all, p.all.is_empty() && p.is_any_reading(), p.is_busy()));
        }
        let n = self.gone_numbers();
        if n > 0 {
            l.push(Line::gap("above numbers"));
            l.push(Line::row("numbers", ic::TAG, "UIDs and GIDs of Deleted Users and Groups", format!("{n} kept free, because files can still belong to them")).opens());
        }
        Sheet { lines: l, ..Default::default() }
    }

    fn backups_sheet(&self, sets: bool) -> Sheet {
        let n = &self.settings.night;
        let mut b = vec![btn(format!("Every Night at {:02}:00, Kept {} Days", n.hour, n.days))];
        let tasks: Vec<bool> = self.nas.readings().flat_map(|(_, r)| r.copies.iter().filter_map(|c| Some(c.task.as_ref()?.off))).collect();
        if sets && !tasks.is_empty() {
            let word = if tasks.iter().all(|off| *off) { "Resume All" } else { "Pause All" };
            b.push(btn(word).off(self.nas.is_busy()));
        }
        let lines = if sets {
            let (picks, bulk) = self.set_picks();
            self.with_backups(|p| self.view(backups::SETS, |v| backups::datasets(p, picks, bulk, v)))
        } else {
            let picked: Vec<Who> = self.picked(backups::MACHINES).iter().filter_map(|k| Self::who(k.strip_prefix("vm ")?)).collect();
            let mut bulk = vec![btn("Back Up Now").first()];
            if picked.iter().all(|w| self.can_back_up(&w.0)) {
                bulk.extend([btn("Back Up Each Night"), btn("Turn Nightly Backup Off").ask("Turn the nightly backup of the selected machines off? The backups that are there stay.", "Turn Off")]);
            }
            self.with_backups(|p| self.view(backups::MACHINES, |v| backups::machines(p, bulk, v)))
        };
        Sheet { buttons: b, lines, ..Default::default() }
    }

    // ------------------------------------------------------------ one machine

    /// Gives what the page of a machine needs to know of it.
    fn with_one<R>(&self, who: &Who, f: impl FnOnce(&fleet::One) -> R) -> Option<R> {
        let place = format!("{}/{}", if who.0 == OWN { OWN.to_string() } else { self.whole(&who.0) }, who.1);
        let host = self.hosts.iter().find(|h| h.id == who.0);
        let on = host.and_then(|h| Some((h, h.machine(who.1)?)));
        let own = if who.0 == OWN { Some(self.settings.servers.get(who.1 as usize)?) } else { None };
        if on.is_none() && own.is_none() {
            return None;
        }
        let known = self.known(&place);
        let target = self.target(&who.0, who.1);
        let report = target.as_ref().filter(|_| known.ubuntu).and_then(|t| self.care.get(t)).and_then(|c| c.report());
        let items: Vec<Item> = self.open_items().into_iter().filter(|i| matches!(&i.place, Spot::Machine(p) | Spot::App(p, ..) if *p == place)).collect();
        let node = on.map(|(h, m)| pages::host_name(h, &m.node)).unwrap_or_default();
        let w = &self.settings.weekly;
        let address = match (on, own) {
            (Some((_, m)), _) => m.address().or(m.guest.address.as_deref()).unwrap_or_default(),
            (_, Some(s)) => &s.address,
            _ => "",
        };
        Some(f(&fleet::One {
            on,
            node: &node,
            name: &self.label(who),
            address,
            known,
            report,
            look: self.sheets.looks.get(who).and_then(|l| l.as_ref().ok()),
            items: &items,
            weekly: if w.on && target.as_ref().is_some_and(|t| w.takes(t)) { w.when() } else { String::new() },
            limit: self.settings.warn.limit,
            working: self.sheets.working.get(who).map(String::as_str),
        }))
    }

    fn machine_page(&self, opened: &str) -> Option<Sheet> {
        let who = self.at_key(opened)?;
        self.with_one(&who, |o| {
            let tabs = o.tabs();
            let tab = tabs.iter().position(|t| t.title == self.sheets.machine_tab).unwrap_or(0);
            let (state, state_text) = o.state();
            let mut s = Sheet { title: o.name.into(), state, state_text, buttons: o.buttons(), ..Default::default() };
            match tabs[tab].title.as_str() {
                fleet::ITS_APPS => {
                    if let Some(server) = self.server_of(&who) {
                        s.lines = fleet::its_apps(&self.seen_apps(&server));
                    }
                }
                fleet::MOUNTS => {
                    if let (Some(r), Some(t)) = (o.report, self.target(&who.0, who.1)) {
                        s.lines = fleet::mounts(r, &self.had(&t), o.known.busy.is_some(), self.care.get(&t).is_some_and(|c| c.is_stuck()));
                    }
                }
                fleet::ITS_UPDATES => {
                    let t = self.target(&who.0, who.1).unwrap_or_default();
                    let c = self.care.get(&t);
                    let w = &self.settings.weekly;
                    s.lines = fleet::its_updates(&Updating { report: o.report, setup: &self.settings.setup, name: o.name, snapshot: o.on.map(|_| !self.settings.no_snapshots), weekly: w.on.then(|| (w.takes(&t), w.when())), doing: c.and_then(|c| c.doing()), busy: o.known.busy.as_deref(), checked: c.map(|c| c.checked()).unwrap_or_default() });
                }
                fleet::KEPT => {
                    let b = self.build(&At::Kept(who.clone()));
                    (s.lines, s.note) = (b.lines, b.note);
                }
                fleet::HARDWARE => {
                    let b = self.build(&At::Hardware(who.clone()));
                    (s.lines, s.note, s.save, s.also, s.save_ready) = (b.lines, b.note, b.save, b.also, b.save_ready);
                }
                fleet::MANAGE => {
                    let name = o.on.and_then(|(_, m)| m.address()).unwrap_or_default();
                    let ip = o.on.and_then(|(_, m)| m.guest.address.as_deref()).unwrap_or_default();
                    let network = match (name, ip) {
                        ("", "") => "Not known".to_string(),
                        (n, i) if n.is_empty() || n == i => i.to_string(),
                        (n, "") => n.to_string(),
                        (n, i) => format!("{n}, {i}"),
                    };
                    let going = self.deleting(&who);
                    s.lines = fleet::manage(o, &network, going.as_ref().map(|g| (g.0.as_str(), g.1.as_str())));
                }
                _ => {
                    s.lines = fleet::summary(o);
                    let quiet: Vec<(Item, i64)> = self.dismissed_items().into_iter().filter(|(i, _)| matches!(&i.place, Spot::Machine(p) | Spot::App(p, ..) if p == opened)).collect();
                    if !quiet.is_empty() {
                        section(&mut s.lines, "Dismissed", "They come back when they get worse");
                        s.lines.push(board::quiet(&quiet));
                    }
                }
            }
            s.dirty = self.is_changed() && self.build(&At::Hardware(who.clone())).dirty;
            (s.tabs, s.tab) = (tabs, tab);
            s
        })
    }

    /// The tabs of the machine that is open.
    pub(super) fn opened_tabs(&self) -> Vec<String> {
        let who = self.main.as_ref().and_then(|w| self.at_key(&w.get_opened()));
        who.and_then(|w| self.with_one(&w, |o| o.tabs().into_iter().map(|t| t.title).collect())).unwrap_or_default()
    }

    pub(super) fn opened_name(&self, opened: &SharedString) -> String {
        self.at_key(opened).map(|w| self.label(&w)).unwrap_or_default()
    }

    /// Another tab of the machine that is open.
    pub(super) fn to_tab(&mut self, title: &str) {
        if let Some(i) = self.opened_tabs().iter().position(|t| t == title) {
            self.on_sheet_click(Press::Tab(i));
        }
    }

    // ------------------------------------------------------------ search

    /// Every machine, app, dataset, user and setting with these words.
    fn found(&self, find: &str) -> Sheet {
        let words: Vec<String> = find.to_lowercase().split_whitespace().map(String::from).collect();
        let mut rows: Vec<(bool, Row)> = vec![];
        let mut add = |key: String, icon: &'static str, name: &str, kind: &str, on: &str, more: &str| {
            let (low, all) = (name.to_lowercase(), format!("{name} {kind} {on} {more}").to_lowercase());
            if words.iter().all(|w| all.contains(w.as_str())) {
                let first = words.first().is_some_and(|w| low.starts_with(w.as_str()));
                rows.push((!first, row(key, name, vec![cell(name).icon(icon), dim(kind), dim(on)]).opens()));
            }
        };
        for h in machines::shown(&self.hosts) {
            for m in &h.reading.machines {
                add(format!("machine {}/{}", h.whole(), m.vmid), ic::DESKTOP, &m.name, if m.container { "Container" } else { "Machine" }, &pages::host_name(h, &m.node), &format!("{} {}", m.vmid, m.address().unwrap_or_default()));
            }
        }
        for (i, s) in self.settings.servers.iter().enumerate() {
            add(format!("machine {OWN}/{i}"), ic::SERVER, &s.name, "Machine", "", &s.address);
        }
        for s in self.servers() {
            for a in self.seen_apps(&s) {
                add(fleet::seen_key(a.at, a.app), ic::APPS, a.app.name(), "App", &s.name, &a.app.about);
            }
        }
        for (a, r) in self.nas.readings() {
            for d in r.datasets.iter().filter(|d| d.is_ours()) {
                add(format!("dataset {a}/{}", d.id), ic::SHARE, d.name(), "Dataset", super::watch::short(a), &d.id);
            }
        }
        for u in crawlspace::core::accounts::people(&self.people.all) {
            add(format!("user {}", u.name), ic::PERSON, &u.name, "User", "TrueNAS", &u.full_name);
        }
        for g in crawlspace::core::accounts::groups(&self.people.all) {
            add(format!("group {}", g.name), ic::PEOPLE, &g.name, "Group", "TrueNAS", "");
        }
        for h in machines::shown(&self.hosts) {
            for n in &h.reading.nodes {
                add(format!("host {}/{}", h.id, n.name), ic::SERVER, &pages::host_name(h, &n.name), "Host", "Proxmox", &n.name);
            }
        }
        for a in self.nas.list.keys() {
            add(format!("nas {a}"), ic::STORAGE, super::watch::short(a), "TrueNAS", "", a);
        }
        for (page, name, more) in KNOWN {
            let on = group(page).iter().find(|p| p.0 == page).map_or("", |p| p.1);
            add(format!("page {page}"), ic::GEAR, name, "Setting", on, more);
        }
        rows.sort_by_key(|r| r.0);
        let lines = if rows.is_empty() {
            vec![Line::row("nothing", ic::INFO, "Nothing Found", "Names of machines, apps, datasets, users and settings are searched")]
        } else {
            vec![plain("found", vec![col("Name", 0), col("Kind", 120), col("Where", 180)], rows.into_iter().map(|r| r.1).collect())]
        };
        Sheet { title: "Search".into(), lines, ..Default::default() }
    }

    pub(super) fn on_search(&mut self, enter: bool) {
        let Some(w) = &self.main else { return };
        let find = w.global::<Sheets>().get_find();
        if enter && !find.trim().is_empty() {
            let first = self.found(&find).lines.iter().find_map(|l| l.table.as_ref()?.rows.first().map(|r| r.key.clone()));
            if let Some(key) = first {
                return self.menu_open(&key);
            }
        }
        self.show_sheets();
    }

    // ------------------------------------------------------------ clicks

    /// Goes to a page of the menu first when it comes from the search. False: the user is asked
    /// about something that is not saved.
    fn leave_for(&mut self, page: i32) -> bool {
        let finds = self.main.as_ref().is_some_and(|w| !w.global::<Sheets>().get_find().is_empty());
        if finds {
            self.visit(page);
        }
        !self.main.as_ref().is_some_and(|w| w.global::<Nav>().get_asking())
    }

    /// A row was clicked.
    pub(super) fn menu_open(&mut self, key: &str) {
        let (what, rest) = key.split_once(' ').unwrap_or((key, ""));
        match what {
            "machine" => self.show_machine(rest.into()),
            "making" => self.open_new(String::new(), String::new()),
            "host" | "node" => {
                let Some((conn, node)) = split(rest).filter(|h| !h.1.is_empty()) else { return self.visit(2) };
                if self.leave_for(0) {
                    self.open_sheet(At::Place(conn, node));
                }
            }
            "app" => {
                if let Some((target, container, id)) = which(key) {
                    if self.leave_for(11) {
                        self.open_sheet(At::App(target, kind_of(container), id));
                    }
                }
            }
            "dataset" | "set" => {
                if let Some((nas, id)) = split(rest) {
                    if self.leave_for(7) {
                        self.open_dataset(nas, id, (what == "set") as usize);
                    }
                }
            }
            "copy" => self.open_copy(rest),
            "vm" => {
                if let Some(who) = Self::who(rest) {
                    self.show_machine(format!("{}/{}", self.whole(&who.0), who.1));
                    self.to_tab(fleet::KEPT);
                }
            }
            "event" => self.open_sheet(At::Event(key.into())),
            "nas" => self.visit(19),
            "page" => self.visit(rest.parse().unwrap_or(2)),
            "user" | "group" => {
                if self.leave_for(8) {
                    self.start_form(if what == "user" { 3 } else { 4 }, rest);
                }
            }
            "numbers" => self.start_form(6, ""),
            _ => {}
        }
    }

    /// A button in a row was clicked.
    pub(super) fn menu_act(&mut self, key: &str, word: &str) {
        let (what, rest) = key.split_once(' ').unwrap_or((key, ""));
        if let Some((nas, id)) = self.nas.opened_dataset() {
            return match (what, word) {
                ("delete", "Delete") => self.delete_dataset(),
                _ => self.kept_act(nas, id, key, word),
            };
        }
        let on_page = self.sheets.stack.is_empty() && self.main.as_ref().is_some_and(|w| w.get_page() == 0 && w.global::<Sheets>().get_find().is_empty());
        if let Some(who) = self.main.as_ref().filter(|_| on_page).and_then(|w| self.at_key(&w.get_opened())) {
            return self.machine_act(&who, key, word);
        }
        match (what, word) {
            ("set", "Set Up Crawlspace") | ("no", "Connections") => self.visit(2),
            ("night" | "week" | "month" | "notify", _) => self.schedule_act(key, word),
            ("unfinished", "Keep") => self.keep_unfinished(rest),
            ("unfinished", _) => self.clean_up(rest.into(), false),
            ("making", _) => self.menu_open(key),
            ("machine", "Update") => self.update_one(key),
            ("machine", _) => {
                if let Some(who) = self.at_key(rest) {
                    self.machine_button(&who, word);
                }
            }
            ("host", "Open SSH") => {
                if let Some((conn, node)) = split(rest) {
                    self.ssh_to(&conn, &node);
                }
            }
            ("node", _) => self.update_one(key),
            ("app", _) => self.app_button(key, word),
            ("release", _) => {
                if let Some(who) = self.at_key(rest) {
                    self.server_act(&who, "upgrade", "Upgrade");
                }
            }
            ("certificates", _) => {
                if self.sheets.renewing.is_empty() {
                    self.sheets.renewing = self.sheets.old.keys().cloned().collect();
                    self.renew_next();
                }
            }
            ("stop" | "run", _) => self.stop_it(what, rest),
            ("copy", "Stop") => self.stop_it("stop", key),
            ("copy", "Log") => self.open_copy(rest),
            ("copy", _) => {
                if let Some((on, c)) = self.copy_at(rest) {
                    self.copy_act(on, c, word);
                }
            }
            ("vm", "Stop") => {
                let run = Self::who(rest).and_then(|w| self.running_row(&w));
                if let Some((first, rest)) = run.as_ref().and_then(|r| r.key.split_once(' ')) {
                    self.stop_it(first, rest);
                }
            }
            ("vm", _) => self.back_up_machine(rest),
            ("left", "Show") => self.open_sheet(At::Left),
            ("left", _) => self.clean_up_left(None),
            ("leftover", _) => {
                if let Some((nas, id)) = rest.split_once(' ') {
                    self.clean_up_left(Some((nas.into(), id.into())));
                }
            }
            ("event", _) => self.menu_open(key),
            ("nas", "Open Web Page") => {
                if !self.demo {
                    sys::open_url(&format!("https://{rest}"));
                }
            }
            ("nas", _) => self.nas_ssh(rest.into()),
            ("alert" | "scrub", _) => self.nas_act(key),
            ("interrupted", "Put Back") => self.put_back(),
            ("interrupted", _) => self.leave_it(),
            ("head", "Add User") => self.start_form(1, ""),
            ("head", "Add Group") => self.start_form(2, ""),
            ("user" | "group", _) => self.menu_open(key),
            _ => log::debug!("no button for {what}"),
        }
    }

    fn machine_act(&mut self, who: &Who, key: &str, word: &str) {
        let (what, rest) = key.split_once(' ').unwrap_or((key, ""));
        match (what, word) {
            ("app", _) => self.app_button(key, word),
            ("address", _) => {
                let address = self.with_one(who, |o| o.address.to_string()).unwrap_or_default();
                match sys::copy_text(&address) {
                    Ok(()) => self.notice("The address is copied.", false),
                    Err(e) => log::error!("clipboard: {e}"),
                }
            }
            ("host", _) => self.open_sheet(At::Host(who.clone())),
            ("number", _) => self.open_sheet(At::Number(who.clone())),
            ("network", _) => {
                if let Some(w) = &self.main {
                    w.global::<Servers>().set_inside(5);
                }
            }
            ("snapshot", _) => {
                self.to_tab(fleet::KEPT);
                self.sheets.naming = Some(String::new());
            }
            ("backup", _) => self.back_up_now(who),
            ("delete", "Cancel") => self.forget_removal(),
            ("delete", _) if rest == "now" => self.remove_now(),
            ("delete", _) => self.ask_removal(who.0.clone(), who.1),
            ("forget", _) => self.forget_server(who.1),
            (_, "Restart" | "Force Stop" | "Put Key" | "Set Up Sudo") => self.machine_button(who, word),
            _ => _ = self.server_act(who, key, word),
        }
    }

    /// What the buttons of a machine do, in a list and at the top of its page.
    fn machine_button(&mut self, who: &Who, word: &str) {
        match word {
            "Put Key" | "Set Up Sudo" => self.put_key(&who.0, who.1),
            "Open SSH" => self.open_ssh(&who.0, who.1),
            "Open Desktop" => self.open_desktop(&who.0, who.1),
            "Console" => self.on_click(super::Click::Console(who.0.clone(), who.1)),
            _ => self.turn(who, word),
        }
    }

    fn app_button(&mut self, key: &str, word: &str) {
        let Some((target, container, id)) = which(key) else { return };
        match word {
            "Open" => self.open_web(&target, kind_of(container), &id),
            "Log" => self.open_sheet(At::App(target, kind_of(container), id)),
            "Update" => self.update_one(key),
            _ => {
                if let Some(p) = Power::of(word) {
                    self.power_apps(vec![(target, container, id)], p);
                }
            }
        }
    }

    fn ssh_to(&mut self, conn: &str, node: &str) {
        if let Some(a) = self.node_address(conn, node) {
            self.open_host(&a);
        }
    }

    pub(super) fn menu_switched(&mut self, key: &str, on: bool) {
        let (what, rest) = key.split_once(' ').unwrap_or((key, ""));
        let target = match what {
            "machine" => self.target_at(rest),
            "each" => self.main.as_ref().and_then(|w| self.target_at(&w.get_opened())),
            _ => return self.settings_switched(key, on),
        };
        if let Some(t) = target {
            self.settings.weekly.by_hand.retain(|x| *x != t);
            if !on {
                self.settings.weekly.by_hand.push(t);
            }
            self.save();
        }
    }

    /// A button beside the title.
    pub(super) fn menu_button(&mut self, at: Option<At>, word: &str) {
        match at {
            Some(At::Event(key)) => {
                self.sheets.history.events.retain(|e| board::event_key(e) != key);
                self.save_history();
                return self.on_sheet_click(Press::Back);
            }
            Some(At::Place(conn, node)) => match word {
                "Open SSH" => return self.ssh_to(&conn, &node),
                "Add Machine" => {
                    let label = self.host_label(&conn, &node);
                    self.close_sheets();
                    return self.open_new(conn, label);
                }
                _ => {
                    if !self.demo {
                        self.open_host_page(&conn, &node);
                    }
                    return;
                }
            },
            _ => {}
        }
        let Some(w) = &self.main else { return };
        if let Some(who) = Some(w.get_opened()).filter(|o| w.get_page() == 0 && !o.is_empty()).and_then(|o| self.at_key(&o)) {
            return self.machine_button(&who, word);
        }
        match (w.get_page(), word) {
            (0, "Add Machine") => self.open_new(String::new(), String::new()),
            (11, _) => {
                self.open_new(String::new(), String::new());
                if let Some(n) = self.new_page().filter(|n| { use slint::Model; n.get_steps().row_count() == 0 }) {
                    n.set_for_app(true);
                }
            }
            (0, "Add Server") => w.global::<Servers>().set_opened("add".into()),
            (0, _) => self.open_old(),
            (16, "Update All") => self.update_all(),
            (16 | 12 | 20, w) if !w.ends_with(" All") => self.visit(18),
            (12, _) => self.turn_all(word == "Resume All"),
            (17, "Clear") => {
                self.sheets.history.events.clear();
                self.save_history();
            }
            (17, _) => self.on_click(super::Click::Logs),
            (7, _) => self.open_new_dataset(),
            _ => {}
        }
        self.show_sheets();
    }

    /// F5 or Check Now: asks the servers again for what is shown.
    pub(super) fn check_page(&mut self, at: Option<At>) {
        if let Some(who) = self.opened_machine().filter(|_| self.sheets.stack.is_empty()) {
            self.look_at(&who);
        }
        match at {
            Some(At::App(..) | At::Place(..) | At::Older(..) | At::Left) => return self.entered(),
            Some(At::Event(_) | At::Ended(..)) => return,
            _ => {}
        }
        let Some(w) = &self.main else { return };
        match w.get_page() {
            12 | 20 => self.open_backups(),
            7 | 8 => self.open_people(),
            19 => {
                self.read_nas();
                self.read_all_temperatures();
            }
            0 | 10 | 11 | 16 => {
                self.check_all();
                self.look_certificates(true);
                self.look_at_images(true);
                self.look_at_all_apps();
                self.ask_nodes(true);
                self.read_nas();
            }
            p => self.on_click(super::Click::PageShown(p)),
        }
    }

    /// Asks the Proxmox hosts for their updates, where the script is there.
    pub(super) fn ask_nodes(&mut self, again: bool) {
        let can = |id: &str| self.demo || self.root.get(id).is_some_and(|r| *r >= ssh::Root::Nightly);
        let all: Vec<(String, String)> = machines::shown(&self.hosts).filter(|h| h.link == Link::Connected && can(&h.id)).flat_map(|h| h.reading.nodes.iter().filter(|n| n.online).map(|n| (h.id.clone(), n.name.clone()))).collect();
        for k in all {
            if again || !self.sheets.nodes.contains_key(&k) {
                self.ask_node(&k.0, &k.1);
            }
        }
    }
}

fn servers_with(all: &[Update]) -> usize {
    all.iter().filter(|u| u.key.starts_with("machine ") && u.updates > Some(0) && u.busy.is_none()).count()
}
