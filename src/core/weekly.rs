//! Updates of the Ubuntu servers once a week, while Crawlspace is open.

use chrono::{DateTime, Datelike, Duration, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Weekly {
    pub on: bool,
    /// 0 is Monday.
    pub day: u32,
    pub hour: u32,
    /// A server that needs a restart after its updates gets it.
    pub restart: bool,
    /// The servers that are left out, as user@host.
    pub by_hand: Vec<String>,
    /// When it ran last or was turned on, in seconds.
    pub last: i64,
    /// What it did the last time, by user@host.
    pub done: BTreeMap<String, Done>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Done {
    pub at: i64,
    pub text: String,
    pub failed: bool,
}

impl Default for Weekly {
    fn default() -> Weekly {
        Weekly { on: false, day: 6, hour: 4, restart: true, by_hand: vec![], last: 0, done: BTreeMap::new() }
    }
}

impl Weekly {
    /// The last time at which it should have begun.
    fn before<Z: TimeZone>(&self, now: &DateTime<Z>) -> Option<DateTime<Z>> {
        let back = (now.weekday().num_days_from_monday() + 7 - self.day.min(6)) % 7;
        let on = |days: i64| {
            let d = now.date_naive() - Duration::days(days);
            // (an hour that the clock leaves out in spring begins with the next one)
            (0..3).find_map(|h| now.timezone().from_local_datetime(&d.and_hms_opt((self.hour.min(23) + h) % 24, 0, 0)?).earliest())
        };
        on(back as i64).filter(|t| t <= now).or_else(|| on(back as i64 + 7))
    }

    /// Whether it should begin now. Also when this PC was off at that time.
    pub fn is_due<Z: TimeZone>(&self, now: &DateTime<Z>) -> bool {
        self.on && self.before(now).is_some_and(|t| t.timestamp() > self.last)
    }

    /// The time for it was more than a day ago: it waits for the next one.
    pub fn is_long_ago<Z: TimeZone>(&self, now: &DateTime<Z>) -> bool {
        self.before(now).is_some_and(|t| now.timestamp() - t.timestamp() > 86400)
    }

    pub fn when(&self) -> String {
        format!("{} at {:02}:00", DAYS[self.day.min(6) as usize], self.hour.min(23))
    }

    pub fn takes(&self, target: &str) -> bool {
        !self.by_hand.iter().any(|t| t == target)
    }

    /// When it begins the next time, in words.
    pub fn next(&self, now: &DateTime<Local>) -> String {
        if self.is_due(now) { "It begins soon".into() } else { format!("The next time is {}", self.when()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn it_begins_once_a_week_also_late() {
        // 2027-01-03 is a Sunday
        let at = |d, h, m| Utc.with_ymd_and_hms(2027, 1, d, h, m, 0).unwrap();
        let mut w = Weekly { on: true, last: at(1, 12, 0).timestamp(), ..Default::default() };
        assert!(!w.is_due(&at(1, 12, 5)) && !w.is_due(&at(3, 3, 59)));
        assert!(w.is_due(&at(3, 4, 0)) && w.is_due(&at(3, 4, 30)) && w.is_due(&at(6, 9, 0)));
        w.last = at(6, 9, 0).timestamp();
        assert!(!w.is_due(&at(6, 9, 1)) && !w.is_due(&at(10, 3, 0)) && w.is_due(&at(10, 4, 1)));
        w.on = false;
        assert!(!w.is_due(&at(20, 0, 0)));
        assert_eq!(w.when(), "Sunday at 04:00");
    }
}
