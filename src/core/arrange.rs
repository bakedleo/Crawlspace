//! What the lists of the window show, in which order and under which headings. Each list has the
//! same three choices: Show, Sort By and Group By.
//!
//! A row keeps its place while the user works in the list: a machine that is shut down stays in a
//! list of those that run, and one with a new state does not jump. All of them find their place
//! anew when the user picks something else or comes back to the page.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// What can be picked in one list. The first of each is what it starts with.
#[derive(Debug, PartialEq, Eq)]
pub struct Ways {
    /// Its name in the settings.
    pub name: &'static str,
    pub filters: &'static [&'static str],
    pub sorts: &'static [&'static str],
    /// Empty: the list has fixed headings.
    pub groups: &'static [&'static str],
}

pub static MACHINES: Ways = Ways {
    name: "machines",
    filters: &["All", "Running", "Off", "Needs a Look", "With Updates", "Ubuntu", "Windows"],
    sorts: &["Name", "State", "Memory", "VM Number"],
    groups: &["Host", "State", "System", "None"],
};
pub static APPS: Ways = Ways {
    name: "apps",
    filters: &["All", "Running", "Off", "Needs a Look", "Containers", "Programs"],
    sorts: &["Name", "State", "Server"],
    groups: &["None", "Server", "State", "Kind"],
};
pub static SHARES: Ways = Ways {
    name: "shares",
    filters: &["All", "Shared", "Not Shared", "Needs a Look"],
    sorts: &["Name", "State", "Size"],
    groups: &["TrueNAS", "State", "None"],
};
pub static PEOPLE: Ways = Ways { name: "people", filters: &["All", "Needs a Look"], sorts: &["Name", "Number"], groups: &[] };

/// (the page has its headings by itself: datasets, and the machines of each host)
pub static BACKUPS: Ways = Ways { name: "backups", filters: &["All", "Needs a Look", "No Backup"], sorts: &["Name", "State", "Last Backup"], groups: &[] };

/// What the settings keep of a list, in words, so that new choices change nothing. The filter is
/// not kept: after a start, nothing is missing from a list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Saved {
    pub sort: String,
    pub group: String,
}

/// The place of a row: a number first, then a text.
pub type Rank = (i64, String);

/// One row, as it is now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct One {
    /// The same for the same thing at any time.
    pub key: String,
    /// The search finds it.
    pub found: bool,
    /// It is among those to show.
    pub fits: bool,
    pub rank: Rank,
    /// Its heading, with the place of that.
    pub group: Rank,
    /// Its state was not read yet, so it may still move once it is.
    pub unread: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub title: String,
    /// Which of the rows, in their order.
    pub rows: Vec<usize>,
}

/// How one list is arranged now.
#[derive(Debug)]
pub struct Order {
    pub ways: &'static Ways,
    pub filter: usize,
    pub sort: usize,
    pub group: usize,
    held: HashMap<String, (bool, Rank, Rank)>,
}

impl Order {
    pub fn new(ways: &'static Ways) -> Order {
        Order { ways, filter: 0, sort: 0, group: 0, held: HashMap::new() }
    }

    /// As the user left it.
    pub fn load(ways: &'static Ways, all: &BTreeMap<String, Saved>) -> Order {
        let saved = all.get(ways.name).cloned().unwrap_or_default();
        let at = |words: &[&str], word: &str| words.iter().position(|w| *w == word).unwrap_or(0);
        Order { sort: at(ways.sorts, &saved.sort), group: at(ways.groups, &saved.group), ..Order::new(ways) }
    }

    pub fn save(&self, all: &mut BTreeMap<String, Saved>) {
        let word = |words: &[&str], i: usize| words.get(i).map(|w| w.to_string()).unwrap_or_default();
        all.insert(self.ways.name.into(), Saved { sort: word(self.ways.sorts, self.sort), group: word(self.ways.groups, self.group) });
    }

    /// The user picked in one of the three: 0 Show, 1 Sort By, 2 Group By.
    pub fn pick(&mut self, which: i32, i: i32) {
        let i = i.max(0) as usize;
        match which {
            0 => self.filter = i.min(self.ways.filters.len().saturating_sub(1)),
            1 => self.sort = i.min(self.ways.sorts.len().saturating_sub(1)),
            _ => self.group = i.min(self.ways.groups.len().saturating_sub(1)),
        }
        self.again();
    }

    /// Every row finds its place anew.
    pub fn again(&mut self) {
        self.held.clear();
    }

    pub fn filter(&self) -> &'static str {
        self.ways.filters.get(self.filter).copied().unwrap_or("All")
    }

    pub fn sort(&self) -> &'static str {
        self.ways.sorts.get(self.sort).copied().unwrap_or("Name")
    }

    pub fn group(&self) -> &'static str {
        self.ways.groups.get(self.group).copied().unwrap_or("None")
    }

    /// The rows to show, below their headings. Equal ones stay in the order in which they come.
    pub fn place(&mut self, all: Vec<One>) -> Vec<Group> {
        self.held.retain(|k, _| all.iter().any(|o| o.key == *k));
        let mut groups: BTreeMap<Rank, Vec<(Rank, usize)>> = BTreeMap::new();
        for (i, o) in all.into_iter().enumerate() {
            let now = (o.fits, o.rank, o.group);
            let (fits, rank, group) = match self.held.get(&o.key) {
                Some(held) => held.clone(),
                None => {
                    if !o.unread {
                        self.held.insert(o.key, now.clone());
                    }
                    now
                }
            };
            if fits && o.found {
                groups.entry(group).or_default().push((rank, i));
            }
        }
        let sorted = |mut rows: Vec<(Rank, usize)>| {
            rows.sort();
            rows.into_iter().map(|r| r.1).collect()
        };
        groups.into_iter().map(|((_, title), rows)| Group { title, rows: sorted(rows) }).collect()
    }
}

/// The arrangement of every list.
#[derive(Debug)]
pub struct Orders {
    pub machines: Order,
    pub apps: Order,
    pub shares: Order,
    pub people: Order,
    pub backups: Order,
}

impl Orders {
    pub fn load(all: &BTreeMap<String, Saved>) -> Orders {
        Orders { machines: Order::load(&MACHINES, all), apps: Order::load(&APPS, all), shares: Order::load(&SHARES, all), people: Order::load(&PEOPLE, all), backups: Order::load(&BACKUPS, all) }
    }

    pub fn each(&mut self) -> [&mut Order; 5] {
        [&mut self.machines, &mut self.apps, &mut self.shares, &mut self.people, &mut self.backups]
    }
}

/// How something does, for the filters and headings that all lists have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Does {
    NeedsALook,
    Running,
    Off,
    NotKnown,
}

impl Does {
    /// The ones to look at come first.
    pub fn rank(self) -> Rank {
        let title = match self {
            Does::NeedsALook => "Needs a Look",
            Does::Running => "Running",
            Does::Off => "Off",
            Does::NotKnown => "Not Known",
        };
        (self as i64, title.into())
    }
}

/// "3 selected", and how many of them the list does not show now.
pub fn selected(all: usize, shown: usize) -> String {
    match all.saturating_sub(shown) {
        0 => format!("{all} selected"),
        n => format!("{all} selected, {n} of them not in view here"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(key: &str, fits: bool, rank: i64, group: &str) -> One {
        One { key: key.into(), found: true, fits, rank: (rank, String::new()), group: (0, group.into()), unread: false }
    }

    fn shown(o: &mut Order, all: &[One]) -> Vec<String> {
        o.place(all.to_vec()).into_iter().map(|g| format!("{}:{}", g.title, g.rows.iter().map(|i| all[*i].key.as_str()).collect::<String>())).collect()
    }

    #[test]
    fn filters_sorts_and_groups() {
        let mut o = Order::new(&MACHINES);
        let all = [one("a", true, 3, "y"), one("b", false, 0, "x"), one("c", true, 1, "y"), one("d", true, 1, "x"), One { found: false, ..one("e", true, 0, "x") }];
        assert_eq!(shown(&mut o, &all), ["x:d", "y:ca"]);
    }

    #[test]
    fn nothing_moves_under_the_user() {
        let mut o = Order::new(&MACHINES);
        assert_eq!(shown(&mut o, &[one("a", true, 1, ""), one("b", true, 2, "")]), [":ab"]);
        // other states, one that no longer fits, and a new one
        let later = [one("a", false, 9, "z"), one("b", true, 0, ""), one("c", true, 0, "")];
        assert_eq!(shown(&mut o, &later), [":cab"]);
        // the search counts at once
        assert_eq!(shown(&mut o, &[later[0].clone(), One { found: false, ..later[1].clone() }]), [":a"]);
        o.again();
        assert_eq!(shown(&mut o, &later), [":bc"]);
        o.pick(1, 2);
        assert_eq!(shown(&mut o, &[one("b", true, 5, ""), one("c", true, 0, "")]), [":cb"]);
    }

    #[test]
    fn what_is_read_later_finds_its_place_then() {
        let mut o = Order::new(&MACHINES);
        let a = one("a", true, 1, "");
        assert_eq!(shown(&mut o, &[One { unread: true, ..one("b", true, 0, "") }, a.clone()]), [":ba"]);
        assert_eq!(shown(&mut o, &[one("b", true, 2, ""), a.clone()]), [":ab"]);
        assert_eq!(shown(&mut o, &[one("b", true, 0, ""), a]), [":ab"]);
    }

    #[test]
    fn the_settings_keep_words() {
        let mut all = BTreeMap::new();
        let mut o = Order::new(&MACHINES);
        o.pick(0, 2);
        o.pick(1, 2);
        o.pick(2, 1);
        o.save(&mut all);
        assert_eq!(all["machines"], Saved { sort: "Memory".into(), group: "State".into() });
        let again = Order::load(&MACHINES, &all);
        assert_eq!((again.filter(), again.sort(), again.group()), ("All", "Memory", "State"));
        // one that is no longer there, and a list without headings to pick
        all.insert("people".into(), Saved { sort: "Shoe Size".into(), group: "State".into() });
        let people = Order::load(&PEOPLE, &all);
        assert_eq!((people.sort(), people.group()), ("Name", "None"));
    }

    #[test]
    fn says_what_is_selected_out_of_view() {
        assert_eq!(selected(3, 3), "3 selected");
        assert_eq!(selected(3, 1), "3 selected, 2 of them not in view here");
    }
}
