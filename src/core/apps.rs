//! What runs on an Ubuntu server that Ubuntu did not bring: programs that somebody installed, and
//! containers of Docker. apps.py finds them there, and starts and stops them.

use crate::core::ubuntu::quoted;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Service,
    Container,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    On,
    Off,
    Paused,
    /// On its way to on or off.
    Busy,
    /// It ended with an error, or ends again each time.
    Failed,
    /// Its package is not installed any more.
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct App {
    pub kind: Kind,
    /// What systemd or Docker calls it.
    pub id: String,
    /// The description of a service, or the image of a container.
    pub about: String,
    pub state: State,
    /// The server starts it when it starts.
    pub boot: bool,
    /// The last line that it wrote, if it failed.
    pub why: String,
    /// The project of Docker Compose that a container belongs to, or "".
    #[serde(default)]
    pub group: String,
    /// Docker removes the container when it stops.
    #[serde(default)]
    pub vanishes: bool,
    /// Its own health check says that something is wrong.
    #[serde(default)]
    pub sick: bool,
    /// The ports at which it listens for others than the server itself.
    #[serde(default)]
    pub ports: Vec<u16>,
}

/// What the page of one of them shows besides.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(default)]
pub struct Details {
    /// Since when it runs, in seconds.
    pub since: i64,
    /// The folders of the server that it uses.
    pub uses: Vec<String>,
    /// When the image of the container was made, in seconds.
    pub made: i64,
    /// Whether its registry has a newer image under the same name. None: nobody knows.
    pub newer: Option<bool>,
    pub log: Vec<String>,
}

/// The demo: what the page of an app says besides.
pub fn demo_details(a: &App) -> Details {
    let now = chrono::Utc::now().timestamp();
    let line = |ago: i64, text: &str| format!("{}  {text}", chrono::DateTime::from_timestamp(now - ago, 0).unwrap_or_default().with_timezone(&chrono::Local).format("%H:%M:%S"));
    Details {
        since: now - 3 * 86_400,
        uses: vec!["/mnt/videos".into()],
        made: if a.kind == Kind::Container { now - 60 * 86_400 } else { 0 },
        newer: Some(a.id.contains("web")),
        log: vec![line(300, "Server is listening on port 8080"), line(299, "Connected to the database"), line(150, "Library scan started"), line(127, "Library scan done, 18 new photos")],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Start,
    Stop,
    Restart,
    Install,
}

impl Power {
    /// What its button says.
    pub const fn word(self) -> &'static str {
        match self {
            Power::Start => "Start",
            Power::Stop => "Stop",
            Power::Restart => "Restart",
            Power::Install => "Install Again",
        }
    }

    pub fn of(word: &str) -> Option<Power> {
        [Power::Start, Power::Stop, Power::Restart, Power::Install].into_iter().find(|p| p.word() == word)
    }

    /// The state of an app meanwhile.
    pub const fn now(self) -> &'static str {
        match self {
            Power::Start => "Starting…",
            Power::Stop => "Stopping…",
            Power::Restart => "Restarting…",
            Power::Install => "Installing…",
        }
    }

    pub fn busy(self, name: &str) -> String {
        match self {
            Power::Start => format!("Starting {name}…"),
            Power::Stop => format!("Stopping {name}…"),
            Power::Restart => format!("Restarting {name}…"),
            Power::Install => format!("Installing {name} again…"),
        }
    }
}

impl App {
    pub fn name(&self) -> &str {
        name(&self.id, self.kind)
    }

    pub fn state_text(&self) -> &'static str {
        match self.state {
            State::On if self.sick => "Unhealthy",
            State::On => "Running",
            State::Off => "Off",
            State::Paused => "Paused",
            State::Busy => "Busy",
            State::Failed => "Problem",
            State::Lost => "Removed",
        }
    }

    /// The line under its name, without a full stop.
    pub fn details(&self) -> String {
        if self.state == State::Lost {
            return self.why.clone();
        }
        let mut parts = vec![];
        match self.kind {
            Kind::Service if self.about != self.id => parts.push(self.about.clone()),
            Kind::Service => {}
            Kind::Container => {
                parts.push(if self.about.is_empty() { "Container".to_string() } else { format!("Container of {}", self.about) });
                if !self.group.is_empty() {
                    parts.push(format!("Part of {}", self.group));
                }
            }
        }
        parts.push(self.note());
        parts.iter().map(|p| p.trim().trim_end_matches('.')).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(". ")
    }

    /// What to know about its state, or "".
    pub fn note(&self) -> String {
        match self.state {
            State::Lost => self.why.clone(),
            State::Failed if !self.why.is_empty() => format!("It ended with: {}", self.why),
            State::Failed => "It ended with an error".into(),
            State::On if self.sick => "Its own health check fails".into(),
            _ if self.vanishes => "Docker removes it when it stops, so it can only be restarted".into(),
            State::On if !self.boot => "Does not start with the server".into(),
            State::Off if self.boot => "Starts again when the server restarts".into(),
            State::Off => "Stays off when the server restarts".into(),
            _ => String::new(),
        }
    }

    pub fn powers(&self) -> &'static [Power] {
        match self.state {
            State::Lost if self.vanishes => &[],
            State::Lost => &[Power::Install],
            State::Off | State::Paused => &[Power::Start],
            _ if self.vanishes => &[Power::Restart],
            _ => &[Power::Restart, Power::Stop],
        }
    }
}

pub fn name(id: &str, kind: Kind) -> &str {
    if kind == Kind::Service { id.strip_suffix(".service").unwrap_or(id) } else { id }
}

/// Runs apps.py on the server.
fn python(what: &str) -> String {
    format!("python3 -I - {what} <<'CRAWLSPACE'\n{}CRAWLSPACE", include_str!("apps.py"))
}

fn word(kind: Kind) -> &'static str {
    if kind == Kind::Service { "service" } else { "container" }
}

/// Only its log, or everything that its page shows.
pub fn about_script(kind: Kind, id: &str, all: bool) -> String {
    python(&format!("{} {} {}", if all { "about" } else { "log" }, word(kind), quoted(id)))
}

pub fn boot_script(kind: Kind, id: &str, on: bool) -> String {
    python(&format!("boot-{} {} {}", if on { "on" } else { "off" }, word(kind), quoted(id)))
}

pub fn update_script(id: &str) -> String {
    python(&format!("update container {}", quoted(id)))
}

/// Installs again what an upgrade took away.
pub fn lost_script() -> String {
    python("install-lost")
}

pub fn read_details(text: &str) -> Option<Details> {
    text.lines().find_map(|l| serde_json::from_str(l.strip_prefix("about=")?).ok())
}

/// Lists them, as lines of a report.
pub fn list_script() -> String {
    python("list")
}

/// The codes for `why` come from apps.py.
pub fn power_script(kind: Kind, id: &str, power: Power) -> String {
    let what = if power == Power::Install { "install".into() } else { power.word().to_lowercase() };
    python(&format!("{what} {} {}", word(kind), quoted(id)))
}

/// One line of the list. None: it is not one.
pub fn read(json: &str) -> Option<App> {
    serde_json::from_str(json).ok()
}

/// In the order of the page: by name, so that nothing moves when one stops.
pub fn sort(all: &mut [App]) {
    all.sort_by_key(|a| (a.name().to_lowercase(), a.kind == Kind::Container));
}

/// None if the answer is not whole.
pub fn read_list(text: &str) -> Option<Vec<App>> {
    let mut all: Vec<App> = text.lines().filter_map(|l| read(l.strip_prefix("app=")?)).collect();
    sort(&mut all);
    text.lines().any(|l| l == "apps=1").then_some(all)
}

/// All apps of a server in a line, with a state and a word for it: 0 good, 2 a problem, 3 nothing
/// that runs.
pub fn summary(all: &[App]) -> (String, i32, String) {
    if all.is_empty() {
        return ("None besides what Ubuntu brings".into(), 3, String::new());
    }
    let bad: Vec<&App> = all.iter().filter(|a| a.sick || matches!(a.state, State::Failed | State::Lost)).collect();
    let off = all.iter().filter(|a| matches!(a.state, State::Off | State::Paused)).count();
    let run = all.len() - bad.len() - off;
    let mut parts = vec![];
    if run > 0 {
        parts.push(format!("{run} {}", if run == 1 { "runs" } else { "run" }));
    }
    if off > 0 {
        parts.push(format!("{off} {} off", if off == 1 { "is" } else { "are" }));
    }
    let mut text = parts.join(", ");
    if let Some(a) = bad.first() {
        let why = a.why.trim_end_matches('.');
        let more = if bad.len() > 1 { format!(", and {} more", bad.len() - 1) } else { String::new() };
        let how = if why.is_empty() { a.state_text().to_lowercase() } else { why.to_string() };
        text = [text, format!("{}: {how}{more}", name(&a.id, a.kind))].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ");
    }
    match bad.len() {
        0 if run == 0 => (text, 3, "Off".into()),
        0 => (text, 0, "Good".into()),
        1 => (text, 2, "1 problem".into()),
        n => (text, 2, format!("{n} problems")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"app={"kind": "service", "id": "sonarr.service", "about": "Sonarr Daemon", "state": "on", "boot": true, "why": ""}
app={"kind": "service", "id": "broken.service", "about": "broken.service", "state": "failed", "boot": true, "why": "no database = at /x."}
app={"kind": "container", "id": "web", "about": "nginx:1", "state": "off", "group": "media", "boot": false, "vanishes": false, "sick": false, "why": ""}
app={"kind": "container", "id": "Tmp", "about": "", "state": "on", "group": "", "boot": false, "vanishes": true, "sick": false, "why": ""}
app={"kind": "of a newer version"}
apps=1
"#;

    #[test]
    fn reads_the_list() {
        let all = read_list(LIST).unwrap();
        let rows: Vec<_> = all.iter().map(|a| (a.name(), a.state_text(), a.details(), a.powers().len())).collect();
        assert_eq!(
            rows,
            [
                ("broken", "Problem", "It ended with: no database = at /x".to_string(), 2),
                ("sonarr", "Running", "Sonarr Daemon".into(), 2),
                ("Tmp", "Running", "Container. Docker removes it when it stops, so it can only be restarted".into(), 1),
                ("web", "Off", "Container of nginx:1. Part of media. Stays off when the server restarts".into(), 1),
            ]
        );
        assert_eq!(read_list(LIST.strip_suffix("apps=1\n").unwrap()), None);
    }

    #[test]
    #[cfg(unix)]
    fn a_name_can_not_carry_a_command() {
        let script = power_script(Kind::Container, "a'; reboot '", Power::Stop);
        assert!(script.starts_with(r"python3 -I - stop container 'a'\''; reboot '\''' <<'CRAWLSPACE'"));
        for s in [script, list_script()] {
            assert!(std::process::Command::new("bash").args(["-n", "-c", &s]).status().unwrap().success());
        }
    }
}
