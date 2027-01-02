//! Tables as plain data: the columns, the rows below their headings, the chips that filter them and
//! the bar for several at once. core/sheet.rs puts one on a page, and ui/table.slint draws it.
//!
//! A row keeps its place while the user works in the list: a machine that is shut down stays among
//! those that run. All of them find their place anew when the user picks something else or comes
//! back to the page.

use super::sheet::{Line, Show};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A button, in a row or at the top of a page.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Btn {
    pub text: String,
    pub primary: bool,
    pub off: bool,
    /// Asked before it is done, or "". `yes`: what the button says then.
    pub question: String,
    pub yes: String,
}

pub fn btn(text: impl Into<String>) -> Btn {
    Btn { text: text.into(), ..Default::default() }
}

impl Btn {
    pub fn first(mut self) -> Btn {
        self.primary = true;
        self
    }

    pub fn off(mut self, off: bool) -> Btn {
        self.off |= off;
        self
    }

    /// Without a word for `yes`, the button keeps its own.
    pub fn ask(mut self, question: impl Into<String>, yes: &str) -> Btn {
        (self.question, self.yes) = (question.into(), yes.into());
        self
    }
}

/// What a row is sorted by in one column.
#[derive(Debug, Clone, PartialEq, PartialOrd)]
pub enum By {
    Number(f64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub text: String,
    pub icon: &'static str,
    /// As in core/sheet.rs.
    pub dot: Option<i32>,
    /// What is less important than the name.
    pub dim: bool,
    pub bold: bool,
    pub bad: bool,
    /// How much is used or done, from 0 to 1: a bar below the text.
    pub part: Option<f32>,
    pub buttons: Vec<Btn>,
    /// To pick one, or to turn it on and off.
    pub choices: Vec<String>,
    pub choice: usize,
    pub switch: Option<bool>,
    /// It can't be chosen or switched now.
    pub off: bool,
    pub by: Option<By>,
}

/// The name of the thing.
pub fn cell(text: impl Into<String>) -> Cell {
    Cell { text: text.into(), ..Default::default() }
}

/// What else there is to know of it.
pub fn dim(text: impl Into<String>) -> Cell {
    Cell { text: text.into(), dim: true, ..Default::default() }
}

pub fn state(dot: i32, text: impl Into<String>) -> Cell {
    Cell { dot: Some(dot), ..dim(text) }
}

pub fn bar(text: impl Into<String>, part: f32, bad: bool) -> Cell {
    Cell { part: Some(part), bad, by: Some(By::Number(part as f64)), ..cell(text) }
}

pub fn buttons(all: impl IntoIterator<Item = Btn>) -> Cell {
    Cell { buttons: all.into_iter().collect(), ..Default::default() }
}

pub fn switch(on: bool) -> Cell {
    Cell { switch: Some(on), ..Default::default() }
}

pub fn choice(all: Vec<String>, now: usize) -> Cell {
    Cell { choices: all, choice: now, ..Default::default() }
}

impl Cell {
    pub fn icon(mut self, icon: &'static str) -> Cell {
        self.icon = icon;
        self
    }

    pub fn bold(mut self) -> Cell {
        self.bold = true;
        self
    }

    pub fn bad(mut self, bad: bool) -> Cell {
        self.bad = bad;
        self
    }

    pub fn by(mut self, n: f64) -> Cell {
        self.by = Some(By::Number(n));
        self
    }

    fn rank(&self) -> By {
        self.by.clone().unwrap_or_else(|| By::Text(self.text.to_lowercase()))
    }
}

/// `width` 0: it gets what the others leave.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Col {
    pub title: &'static str,
    pub width: u32,
    pub right: bool,
    /// A click on its heading sorts by it.
    pub sorts: bool,
    /// A small window leaves it out.
    pub wide: bool,
}

pub const fn col(title: &'static str, width: u32) -> Col {
    Col { title, width, right: false, sorts: !title.is_empty(), wide: false }
}

impl Col {
    /// At the right of its column, as numbers and buttons are.
    pub const fn right(mut self) -> Col {
        self.right = true;
        self
    }

    pub const fn wide(mut self) -> Col {
        self.wide = true;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    /// The same for the same thing at any time.
    pub key: String,
    /// What a screen reader says for it, such as "photos on nas-main".
    pub name: String,
    pub cells: Vec<Cell>,
    /// A heading in the table, for the rows below it.
    pub head: bool,
    pub opens: bool,
    /// It has a check box, and that is on.
    pub picks: bool,
    pub picked: bool,
    /// The heading that it belongs to, by its key.
    pub below: String,
    /// The chips that it counts for.
    pub chips: Vec<&'static str>,
    /// What the search finds besides the cells.
    pub words: String,
    /// Its state was not read yet, so it may still move once it is.
    pub unread: bool,
}

pub fn row(key: impl Into<String>, name: impl Into<String>, cells: Vec<Cell>) -> Row {
    Row { key: key.into(), name: name.into(), cells, ..Default::default() }
}

impl Row {
    pub fn opens(mut self) -> Row {
        self.opens = true;
        self
    }

    pub fn picks(mut self, can: bool) -> Row {
        self.picks = can;
        self
    }

    pub fn below(mut self, heading: impl Into<String>) -> Row {
        self.below = heading.into();
        self
    }

    pub fn chip(mut self, word: &'static str, on: bool) -> Row {
        if on {
            self.chips.push(word);
        }
        self
    }
}

/// Something to choose in the bar for several rows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pick {
    pub name: &'static str,
    pub choices: Vec<String>,
    pub choice: usize,
}

/// What is drawn.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub cols: Vec<Col>,
    /// The headings of the columns are shown, the rows have check boxes.
    pub titles: bool,
    pub checks: bool,
    /// A long text gets more lines.
    pub wraps: bool,
    /// The column that it is sorted by, and whether that is from the end.
    pub sort: usize,
    pub down: bool,
    /// Every row that can be picked is.
    pub all: bool,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chip {
    pub title: String,
    pub count: usize,
    pub dot: Option<i32>,
    pub on: bool,
}

/// What the settings keep of a list: the title of a column, so that new columns change nothing. The
/// filter is not kept: after a start, nothing is missing from a list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Saved {
    pub sort: String,
    pub down: bool,
    /// All rows in one list, without their headings.
    pub flat: bool,
}

type Held = (Vec<&'static str>, By);

/// How one list is shown now.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub saved: Saved,
    /// "" shows all.
    pub chip: String,
    pub picked: BTreeSet<String>,
    held: HashMap<String, Held>,
    /// The rows that are shown, with those that can be picked first known after `List::lines`.
    shown: Vec<(String, String, bool)>,
}

impl View {
    pub fn of(saved: Option<&Saved>) -> View {
        View { saved: saved.cloned().unwrap_or_default(), ..Default::default() }
    }

    /// Every row finds its place anew.
    pub fn again(&mut self) {
        self.held.clear();
    }

    /// A click on the heading of a column: by it, and then the other way around.
    pub fn sort(&mut self, title: &str) {
        if self.saved.sort == title {
            self.saved.down = !self.saved.down;
        } else {
            (self.saved.sort, self.saved.down) = (title.into(), false);
        }
        self.again();
    }

    pub fn filter(&mut self, chip: &str) {
        self.chip = if chip == ALL { String::new() } else { chip.into() };
        self.again();
    }

    pub fn group(&mut self) {
        self.saved.flat = !self.saved.flat;
        self.again();
    }

    pub fn pick(&mut self, key: &str, on: bool) {
        if on {
            self.picked.insert(key.into());
        } else {
            self.picked.remove(key);
        }
    }

    /// Every row that is shown, or those below one heading.
    pub fn pick_all(&mut self, below: Option<&str>, on: bool) {
        let keys: Vec<String> = self.shown.iter().filter(|(_, b, can)| *can && below.is_none_or(|k| k == b)).map(|(k, ..)| k.clone()).collect();
        keys.iter().for_each(|k| self.pick(k, on));
    }
}

pub const ALL: &str = "All";

/// A list before the user's view of it is applied.
#[derive(Default)]
pub struct List {
    /// The same at any time, for the clicks on it.
    pub key: &'static str,
    pub cols: Vec<Col>,
    /// The chips besides "All", in their order, with a dot.
    pub chips: Vec<(&'static str, Option<i32>)>,
    /// What the rows are grouped by, such as "Host", or "".
    pub group: &'static str,
    /// The headings in their order.
    pub heads: Vec<Row>,
    pub rows: Vec<Row>,
    /// What can be done with several, by how many are picked.
    pub bulk: Vec<Btn>,
    pub picks: Vec<Pick>,
    pub bulk_note: String,
    /// What it says when there is nothing at all.
    pub empty: (String, String),
}

impl List {
    /// The lines of it: the chips or the bar, and the table.
    pub fn lines(mut self, v: &mut View) -> Vec<Line> {
        v.picked.retain(|k| self.rows.iter().any(|r| r.key == *k && r.picks));
        v.held.retain(|k, _| self.rows.iter().any(|r| r.key == *k));
        if self.rows.is_empty() && self.heads.is_empty() {
            if self.empty.0.is_empty() {
                return vec![];
            }
            let l = Line::row(&format!("no {}", self.key), super::sheet::ic::INFO, &self.empty.0, &self.empty.1);
            // (nothing is connected that it could be about)
            return vec![if self.empty.1.starts_with("Connect ") { l.act("Connections").first() } else { l }];
        }
        let sort = self.cols.iter().position(|c| c.sorts && c.title == v.saved.sort).or(self.cols.iter().position(|c| c.sorts)).unwrap_or(0);
        let count = |w: &str| self.rows.iter().filter(|r| r.chips.contains(&w)).count();
        // (one that shows nothing any more stays while the user is in it)
        if !v.chip.is_empty() && !self.chips.iter().any(|c| c.0 == v.chip) {
            v.chip.clear();
        }
        let mut chips: Vec<Chip> = self.chips.iter().map(|(t, dot)| Chip { title: t.to_string(), count: count(t), dot: *dot, on: v.chip == *t }).filter(|c| c.count > 0 || c.on).collect();
        chips.insert(0, Chip { title: ALL.into(), count: self.rows.len(), dot: None, on: v.chip.is_empty() });
        let many = self.heads.len() > 1;
        let grouped = !self.group.is_empty() && !(v.saved.flat && many);

        let mut order: BTreeMap<usize, Vec<(By, Row)>> = BTreeMap::new();
        for mut r in std::mem::take(&mut self.rows) {
            let now: Held = (r.chips.clone(), r.cells.get(sort).map_or(By::Number(0.0), Cell::rank));
            let (chips, rank) = match v.held.get(&r.key) {
                Some(h) => h.clone(),
                None => {
                    if !r.unread {
                        v.held.insert(r.key.clone(), now.clone());
                    }
                    now
                }
            };
            if !v.chip.is_empty() && !chips.iter().any(|c| *c == v.chip) {
                continue;
            }
            r.picked = v.picked.contains(&r.key);
            let at = if grouped { self.heads.iter().position(|h| h.key == r.below).unwrap_or(usize::MAX) } else { 0 };
            order.entry(at).or_default().push((rank, r));
        }
        for rows in order.values_mut() {
            // (equal ones stay in the order in which they come)
            rows.sort_by(|a, b| {
                let o = a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal);
                if v.saved.down { o.reverse() } else { o }
            });
        }
        let checks = order.values().flatten().any(|(_, r)| r.picks);
        v.shown = order.values().flatten().map(|(_, r)| (r.key.clone(), r.below.clone(), r.picks)).collect();
        let all = |rows: &mut dyn Iterator<Item = &(By, Row)>| {
            let mut rows = rows.filter(|r| r.1.picks).peekable();
            rows.peek().is_some() && rows.all(|r| r.1.picked)
        };
        let every = all(&mut order.values().flatten());
        let mut rows = vec![];
        if grouped {
            for (i, h) in self.heads.iter().enumerate() {
                let below = order.remove(&i).unwrap_or_default();
                // (an empty heading says something only when all is shown)
                if below.is_empty() && !v.chip.is_empty() {
                    continue;
                }
                rows.push(Row { head: true, picks: below.iter().any(|r| r.1.picks), picked: all(&mut below.iter()), ..h.clone() });
                rows.extend(below.into_iter().map(|r| r.1));
            }
        }
        rows.extend(order.into_values().flatten().map(|r| r.1));

        let picked = v.picked.len();
        let hidden = v.picked.iter().filter(|k| !v.shown.iter().any(|s| s.0 == **k)).count();
        let mut out = vec![];
        if picked > 0 {
            let title = if hidden > 0 { format!("{picked} selected, {hidden} not shown here") } else { format!("{picked} selected") };
            out.push(Line { show: Show::Bar, key: format!("bar {}", self.key), title, sub: self.bulk_note, text: self.key.into(), buttons: self.bulk, picks: self.picks, ..Default::default() });
        } else if chips.len() > 1 || many && !self.group.is_empty() {
            let group = if many && !self.group.is_empty() { format!("Group by {}", self.group) } else { String::new() };
            out.push(Line { show: Show::Chips, key: format!("chips {}", self.key), title: group, sub: self.key.into(), on: !v.saved.flat, chips: if chips.len() > 1 { chips } else { vec![] }, ..Default::default() });
        }
        let t = Table { titles: self.cols.iter().any(|c| !c.title.is_empty()), cols: self.cols, checks, wraps: false, sort, down: v.saved.down, all: every, rows };
        if t.rows.is_empty() {
            out.push(Line::hint(&format!("none {}", self.key), "Nothing fits this filter now."));
        } else {
            out.push(Line { show: Show::Table, key: format!("table {}", self.key), title: self.key.into(), table: Some(Box::new(t)), ..Default::default() });
        }
        out
    }
}

/// A table without titles, filters or a view: facts with their buttons.
pub fn plain(key: &str, cols: Vec<Col>, rows: Vec<Row>) -> Line {
    Line { show: Show::Table, key: key.into(), table: Some(Box::new(Table { titles: cols.iter().any(|c| !c.title.is_empty()), cols: cols.into_iter().map(|c| Col { sorts: false, ..c }).collect(), rows, ..Default::default() })), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> List {
        let r = |key: &str, host: &str, used: f64, bad: bool| row(key, key, vec![cell(key), dim(used.to_string()).by(used)]).below(host).picks(key != "nas").chip("Problems", bad);
        List {
            key: "x",
            cols: vec![col("Name", 0), col("Used", 60).right()],
            chips: vec![("Problems", Some(2)), ("Off", Some(3))],
            group: "Host",
            heads: vec![row("attic", "Attic", vec![cell("Attic")]), row("cellar", "Cellar", vec![cell("Cellar")])],
            rows: vec![r("web", "cellar", 9.0, true), r("files", "attic", 70.0, false), r("nas", "attic", 8.0, false)],
            bulk: vec![btn("Start")],
            ..Default::default()
        }
    }

    fn keys(l: &[Line]) -> Vec<String> {
        l.iter().filter_map(|l| l.table.as_ref()).flat_map(|t| t.rows.iter().map(|r| r.key.clone())).collect()
    }

    #[test]
    fn sorts_below_the_headings_and_without_them() {
        let mut v = View::default();
        assert_eq!(keys(&list().lines(&mut v)), ["attic", "files", "nas", "cellar", "web"]);
        v.sort("Used");
        assert_eq!(keys(&list().lines(&mut v)), ["attic", "nas", "files", "cellar", "web"]);
        v.group();
        assert_eq!(keys(&list().lines(&mut v)), ["nas", "web", "files"]);
        v.sort("Used");
        assert_eq!(keys(&list().lines(&mut v)), ["files", "web", "nas"]);
    }

    #[test]
    fn a_chip_leaves_the_others_out_and_an_empty_one_is_not_there() {
        let mut v = View::default();
        let all = list().lines(&mut v);
        let chips: Vec<(&str, usize)> = all[0].chips.iter().map(|c| (c.title.as_str(), c.count)).collect();
        assert_eq!(chips, [("All", 3), ("Problems", 1)]);
        v.filter("Problems");
        assert_eq!(keys(&list().lines(&mut v)), ["cellar", "web"]);
        // (it is well now, and stays until the user looks at something else)
        let mut l = list();
        l.rows[0].chips.clear();
        assert_eq!(keys(&l.lines(&mut v)), ["cellar", "web"]);
        v.again();
        let mut l = list();
        l.rows[0].chips.clear();
        let none = l.lines(&mut v);
        assert_eq!((keys(&none).len(), none[1].show), (0, Show::Hint));
        v.filter(ALL);
        assert_eq!(keys(&list().lines(&mut v)).len(), 5);
    }

    #[test]
    fn a_heading_picks_what_is_below_it_and_the_bar_comes() {
        let mut v = View::default();
        list().lines(&mut v);
        v.pick_all(Some("attic"), true);
        // (one that can't be picked is left out)
        assert_eq!(v.picked.iter().collect::<Vec<_>>(), ["files"]);
        let l = list().lines(&mut v);
        assert_eq!((l[0].show, l[0].title.as_str()), (Show::Bar, "1 selected"));
        let t = l[1].table.as_ref().unwrap();
        assert!(t.rows[0].picked && !t.rows[3].picked && !t.all);
        v.filter("Problems");
        assert_eq!(list().lines(&mut v)[0].title, "1 selected, 1 not shown here");
        // (a machine that is gone is not picked any more)
        let mut l = list();
        l.rows.remove(1);
        l.lines(&mut v);
        assert!(v.picked.is_empty());
    }

    #[test]
    fn a_list_with_nothing_in_it_says_so() {
        let l = List { key: "x", empty: ("No Apps".into(), "They appear here".into()), ..Default::default() }.lines(&mut View::default());
        assert_eq!((l.len(), l[0].title.as_str()), (1, "No Apps"));
    }
}
