//! A page as plain data: its lines, and what each of them can do. The pages in core/pages.rs are
//! made of it, and the window draws whatever there is, so a new page needs no drawing of its own.

use super::table::{Btn, Chip, Pick, Table};
use chrono::{Local, TimeZone};

/// Symbols of Segoe Fluent Icons, as in ui/shared.slint.
pub mod ic {
    pub const SERVER: &str = "\u{E977}";
    pub const DESKTOP: &str = "\u{E7F4}";
    pub const SHARE: &str = "\u{E8B7}";
    pub const KEY: &str = "\u{E8D7}";
    pub const SYNC: &str = "\u{E895}";
    pub const INFO: &str = "\u{E946}";
    pub const RESTART: &str = "\u{E72C}";
    pub const CAMERA: &str = "\u{E722}";
    pub const POWER: &str = "\u{E7E8}";
    pub const SHIELD: &str = "\u{EA18}";
    pub const STORAGE: &str = "\u{EDA2}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const GLOBE: &str = "\u{E774}";
    pub const TAG: &str = "\u{E8EC}";
    pub const CHECK: &str = "\u{E73E}";
    pub const BIN: &str = "\u{E74D}";
    pub const RESIZE: &str = "\u{E740}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const CHIP: &str = "\u{E950}";
    pub const PULSE: &str = "\u{E9D9}";
    pub const APPS: &str = "\u{E71D}";
    /// A container.
    pub const BOX: &str = "\u{E7B8}";
    pub const PLUG: &str = "\u{E968}";
    pub const GEAR: &str = "\u{E713}";
    pub const COLOR: &str = "\u{E790}";
    pub const CLOCK: &str = "\u{E823}";
    pub const PERSON: &str = "\u{E77B}";
    pub const PEOPLE: &str = "\u{E716}";
    pub const HOME: &str = "\u{E80F}";
    pub const FILE: &str = "\u{E8A5}";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    #[default]
    Row,
    Heading,
    Choice,
    Switch,
    Text,
    Meters,
    Hint,
    /// What a program wrote.
    Log,
    Gap,
    /// A table of core/table.rs, and the line above it: what filters it, or what can be done with
    /// those that are picked.
    Table,
    Chips,
    Bar,
    Tiles,
    /// It goes for good: `text` is the name to type first.
    Confirm,
}

/// A Proxmox host or a TrueNAS on the overview.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tile {
    pub key: String,
    pub icon: &'static str,
    pub title: String,
    pub sub: String,
    pub state: i32,
    pub state_text: String,
    pub meters: Vec<Meter>,
}

/// How much of something is used.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meter {
    pub name: String,
    pub text: String,
    /// 0 to 1.
    pub part: f32,
    pub bad: bool,
}

/// Dots: 0 good, 1 needs a look, 2 problem, 3 nothing.
pub const GOOD: i32 = 0;
pub const LOOK: i32 = 1;
pub const BAD: i32 = 2;
pub const IDLE: i32 = 3;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    pub show: Show,
    /// What a click on it is about. The same for the same thing at any time.
    pub key: String,
    pub icon: &'static str,
    pub title: String,
    pub sub: String,
    /// The line below the title is about a problem.
    pub bad: bool,
    pub state: i32,
    pub state_text: String,
    /// Its button, and what is asked before it does that.
    pub action: String,
    pub question: String,
    /// What the button says then.
    pub yes: String,
    pub primary: bool,
    /// A second button, which never asks.
    pub other: String,
    pub opens: bool,
    /// It can't be used now.
    pub off: bool,
    pub choices: Vec<String>,
    pub choice: usize,
    pub on: bool,
    /// What is typed, or the log.
    pub text: String,
    pub meters: Vec<Meter>,
    pub table: Option<Box<Table>>,
    pub chips: Vec<Chip>,
    pub buttons: Vec<Btn>,
    pub picks: Vec<Pick>,
    pub tiles: Vec<Tile>,
}

impl Line {
    fn of(show: Show, key: &str, icon: &'static str, title: impl Into<String>, sub: impl Into<String>) -> Line {
        Line { show, key: key.into(), icon, title: title.into(), sub: sub.into(), ..Default::default() }
    }

    pub fn row(key: &str, icon: &'static str, title: impl Into<String>, sub: impl Into<String>) -> Line {
        Line::of(Show::Row, key, icon, title, sub)
    }

    /// A row with a bar at its bottom, for something that is going on. `part`: how much is done,
    /// from 0 to 1. None: nobody knows, so there is no bar.
    pub fn progress(key: &str, icon: &'static str, title: impl Into<String>, sub: impl Into<String>, part: Option<f32>) -> Line {
        Line { meters: part.map(|part| Meter { part, ..Default::default() }).into_iter().collect(), ..Line::row(key, icon, title, sub) }
    }

    pub fn heading(key: &str, title: impl Into<String>, hint: impl Into<String>) -> Line {
        Line::of(Show::Heading, key, "", title, hint)
    }

    pub fn gap(key: &str) -> Line {
        Line::of(Show::Gap, key, "", "", "")
    }

    pub fn hint(key: &str, text: impl Into<String>) -> Line {
        Line::of(Show::Hint, key, "", "", text)
    }

    pub fn log(key: &str, text: impl Into<String>) -> Line {
        Line { text: text.into(), ..Line::of(Show::Log, key, "", "", "") }
    }

    pub fn choice(key: &str, icon: &'static str, title: impl Into<String>, sub: impl Into<String>, choices: Vec<String>, choice: usize) -> Line {
        Line { choices, choice, ..Line::of(Show::Choice, key, icon, title, sub) }
    }

    pub fn switch(key: &str, icon: &'static str, title: impl Into<String>, sub: impl Into<String>, on: bool) -> Line {
        Line { on, ..Line::of(Show::Switch, key, icon, title, sub) }
    }

    pub fn typed(key: &str, icon: &'static str, title: impl Into<String>, sub: impl Into<String>, text: impl Into<String>) -> Line {
        Line { text: text.into(), ..Line::of(Show::Text, key, icon, title, sub) }
    }

    pub fn meters(key: &str, icon: &'static str, title: impl Into<String>, meters: Vec<Meter>) -> Line {
        Line { meters, ..Line::of(Show::Meters, key, icon, title, "") }
    }

    pub fn tiles(key: &str, tiles: Vec<Tile>) -> Line {
        Line { tiles, ..Line::of(Show::Tiles, key, "", "", "") }
    }

    /// `name`: what has to be typed, or "" when it can't be done.
    pub fn confirm(key: &str, title: impl Into<String>, about: impl Into<String>, name: &str) -> Line {
        Line { text: name.into(), ..Line::of(Show::Confirm, key, ic::BIN, title, about) }
    }

    pub fn act(mut self, button: &str) -> Line {
        self.action = button.into();
        self
    }

    /// The button asks this first, and says `yes` then.
    pub fn ask(mut self, question: impl Into<String>, yes: &str) -> Line {
        (self.question, self.yes) = (question.into(), yes.into());
        self
    }

    pub fn other(mut self, button: &str) -> Line {
        self.other = button.into();
        self
    }

    pub fn first(mut self) -> Line {
        self.primary = true;
        self
    }

    pub fn state(mut self, dot: i32, text: impl Into<String>) -> Line {
        (self.state, self.state_text) = (dot, text.into());
        self
    }

    pub fn opens(mut self) -> Line {
        self.opens = true;
        self
    }

    pub fn off(mut self, off: bool) -> Line {
        self.off |= off;
        self
    }

    pub fn bad(mut self, bad: bool) -> Line {
        self.bad = bad;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sheet {
    pub title: String,
    pub state: i32,
    pub state_text: String,
    /// Its buttons beside the title.
    pub buttons: Vec<Btn>,
    /// A tab for each part of it, and the one that is shown.
    pub tabs: Vec<Tab>,
    pub tab: usize,
    /// The main button at the bottom, or "", and a second one.
    pub save: String,
    pub also: String,
    pub save_ready: bool,
    /// Something was picked that is not saved.
    pub dirty: bool,
    pub note: String,
    pub lines: Vec<Line>,
}

/// A part of a page: what it is called, how many things are in it, and a dot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tab {
    pub title: String,
    pub count: String,
    pub dot: Option<i32>,
}

pub fn tab(title: &str, count: usize, dot: Option<i32>) -> Tab {
    Tab { title: title.into(), count: if count > 0 { count.to_string() } else { String::new() }, dot }
}

/// A heading with a gap above it.
pub fn section(all: &mut Vec<Line>, title: &str, hint: &str) {
    if !all.is_empty() {
        all.push(Line::gap(&format!("gap {title}")));
    }
    all.push(Line::heading(&format!("head {title}"), title, hint));
}

/// "today 15:18", "yesterday 21:14" or "28 December 03:04". In seconds.
pub fn when(at: i64) -> String {
    let (Some(t), now) = (Local.timestamp_opt(at, 0).single(), Local::now()) else { return "at a time that is not known".into() };
    match (now.date_naive() - t.date_naive()).num_days() {
        0 => t.format("today %H:%M").to_string(),
        1 => t.format("yesterday %H:%M").to_string(),
        d if d.abs() < 300 => t.format("%-d %B %H:%M").to_string(),
        _ => t.format("%-d %B %Y").to_string(),
    }
}

/// Only the day.
pub fn day(at: i64) -> String {
    Local.timestamp_opt(at, 0).single().map(|t| t.format("%-d %B").to_string()).unwrap_or_default()
}

pub fn upper(t: &str) -> String {
    let mut c = t.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}
