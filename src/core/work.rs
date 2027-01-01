//! What updates and upgrades do on an Ubuntu server: how far they are, and what they did.

use base64::Engine;

/// Before the work: which packages there are. All of it runs as root in bash on the server.
pub const BEGIN: &str = r#"d=/var/lib/crawlspace; mkdir -p $d
  packages() { dpkg-query -W -f '${db:Status-Status} ${Package}:${Architecture} ${Version}\n' | sed -n 's/^installed //p' | sort; }
  packages >$d/before; apt-mark showmanual >$d/manual 2>/dev/null
  { echo kind=update; echo "start=$(date +%s)"; } >$d/doing"#;

/// The same for work that goes on where the last one ended.
pub const GO_ON: &str = r#"d=/var/lib/crawlspace; mkdir -p $d
  packages() { dpkg-query -W -f '${db:Status-Status} ${Package}:${Architecture} ${Version}\n' | sed -n 's/^installed //p' | sort; }
  [ -e $d/doing ] && [ -e $d/before ] || { packages >$d/before; apt-mark showmanual >$d/manual 2>/dev/null; echo "start=$(date +%s)" >$d/doing; }"#;

/// After it: what is different. `$code` is how it ended.
pub const END: &str = r#"packages >$d/after
  {
    cat $d/doing; echo "end=$(date +%s)"; echo "code=$code"
    awk 'NR==FNR{a[$1]=$2;next} !($1 in a){print "new=" $1 " " $2;next} {if(a[$1]!=$2) print "changed=" $1 " " a[$1] " " $2; delete a[$1]} END{for(p in a) print "gone=" p " " a[p]}' $d/before $d/after
    find /etc -xdev \( -name '*.dpkg-dist' -o -name '*.ucf-dist' \) -cnewer $d/before 2>/dev/null | sed 's/\.\(dpkg\|ucf\)-dist$//; s/^/kept=/'
    [ $code = 0 ] || echo "log=$(for f in /var/log/crawlspace-update.log /var/log/crawlspace-upgrade.log; do [ $f -nt $d/before ] && tail -c 20000 $f | tr '\r' '\n' | grep -v -e '^(Reading database' -e '^[[:space:]]*$' | tail -n 40 | cut -c1-300; done | tail -n 60 | base64 -w0)"
  } >$d/last.new && mv $d/last.new $d/last
  # (what an upgrade took away, although somebody had installed it by its name)
  grep -q '^kind=upgrade' $d/last && sed -n 's/^gone=\([^: ]*\).*/\1/p' $d/last | grep -Fx -f $d/manual | grep -Ev '^(lib|linux-|python3|gcc-|cpp-)' >>$d/lost"#;

/// How far it is. Both kinds write what they do to a log.
pub fn progress_script(upgrade: bool) -> String {
    r#"{
log=/var/log/crawlspace-@KIND@.log
systemctl is-active -q crawlspace-@KIND@ || exit 0
[ -e $log ] || exit 0
tr '\r' '\n' <$log | awk '
  /^[0-9]+ upgraded, [0-9]+ newly installed/ { total=$1+$3; got=un=set=0 }
  /^Get:/ { got++ }
  /^fetched .*\.deb \(/ { split($0, p, "[(]"); split(p[2], q, "/"); percent=int(q[1]) }
  /^Unpacking / { un++; now=$2 }
  /^Setting up / { set++; now=$3 }
  END { print "total=" total+0; print "got=" got+0; print "percent=" percent+0; print "unpacked=" un+0; print "ready=" set+0; print "now=" now }'
[ @KIND@ = upgrade ] && awk '/ DEBUG (Install|Upgrade): /{ n[$4]=NF-4 } END { print "total=" n["Install:"]+n["Upgrade:"] }' /var/log/dist-upgrade/main.log 2>/dev/null
echo "tail=$(tail -c 20000 $log | tr '\r' '\n' | grep -v -e '^(Reading database' -e '^[[:space:]]*$' | tail -n 30 | cut -c1-200 | base64 -w0)"
echo end=1
} </dev/null
"#
    .replace("@KIND@", if upgrade { "upgrade" } else { "update" })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    /// One line, without a full stop.
    pub step: String,
    /// The last lines of the log.
    pub lines: String,
}

/// None if it does not run or the answer is not whole.
pub fn read_progress(text: &str, upgrade: bool) -> Option<Progress> {
    let get = |k: &str| text.lines().rev().filter_map(|l| l.split_once('=')).find(|(n, _)| *n == k).map(|(_, v)| v.trim());
    let number = |k: &str| get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    get("end")?;
    let lines = String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(get("tail")?).ok()?).trim_end().to_string();
    let (total, unpacked, ready) = (number("total"), number("unpacked"), number("ready"));
    let step = if unpacked + ready > 0 {
        let now = get("now").unwrap_or_default().split(':').next().unwrap_or_default().to_string();
        // (each package is unpacked and then set up)
        match ((unpacked + ready) * 100).checked_div(total * 2) {
            Some(p) if p >= 100 => "Finishing up".into(),
            Some(p) => format!("Installing {total} packages, {p}% done. Now {now}"),
            None => format!("Installing. Now {now}"),
        }
    } else if upgrade && number("percent") > 0 {
        format!("Downloading, {}% done", number("percent").min(100))
    } else if !upgrade && total > 0 {
        format!("Downloading {} of {total} packages", number("got").min(total))
    } else if upgrade {
        "Finding out what the new release changes".into()
    } else {
        "Looking for updates".into()
    };
    Some(Progress { step, lines })
}

/// Where a server gets packages from besides Ubuntu.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Source {
    pub id: String,
    pub site: String,
    pub suites: String,
    pub on: bool,
    /// It is off because Ubuntu turned it off for a new release.
    pub by_upgrade: bool,
}

impl Source {
    pub fn read(v: &str) -> Option<Source> {
        let p: Vec<&str> = v.split('\t').collect();
        let [how, id, site, suites] = p[..] else { return None };
        Some(Source { id: id.into(), site: site.into(), suites: suites.trim().into(), on: how == "on", by_upgrade: how == "upgrade" })
    }
}

/// What the last updates or upgrade did, as the server wrote it down.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Work {
    pub upgrade: bool,
    /// The release before an upgrade.
    pub was: String,
    pub start: i64,
    pub end: i64,
    pub code: i32,
    /// Name, version before and after.
    pub changed: Vec<(String, String, String)>,
    pub new: Vec<(String, String)>,
    pub gone: Vec<(String, String)>,
    /// Settings files that somebody changed and that stayed as they were.
    pub kept: Vec<String>,
    /// The end of the log, if it stopped.
    pub log: String,
}

fn count(n: usize, one: &str, more: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {more}") }
}

impl Work {
    pub fn read(&mut self, k: &str, v: &str) {
        let mut p = v.split(' ').map(str::to_string);
        // (the architecture says nothing to people)
        let name = p.next().map(|n| n.split(':').next().unwrap_or_default().to_string()).unwrap_or_default();
        match k {
            "kind" => self.upgrade |= v == "upgrade",
            "was" => self.was = v.into(),
            "start" => self.start = v.parse().unwrap_or(0),
            "end" => self.end = v.parse().unwrap_or(0),
            "code" => self.code = v.parse().unwrap_or(1),
            "changed" => self.changed.extend(p.next().zip(p.next()).map(|(a, b)| (name, a, b))),
            "new" => self.new.extend(p.next().map(|a| (name, a))),
            "gone" => self.gone.extend(p.next().map(|a| (name, a))),
            "log" => self.log = base64::engine::general_purpose::STANDARD.decode(v).map(|b| String::from_utf8_lossy(&b).trim_end().to_string()).unwrap_or_default(),
            "kept" => self.kept.push(v.into()),
            _ => {}
        }
    }

    pub fn title(&self) -> &'static str {
        if self.upgrade { "Last Upgrade" } else { "Last Update" }
    }

    /// What it did in one line. `at` is when it ended.
    pub fn about(&self, at: &str) -> String {
        let mut parts = vec![format!("{at}, took {}", minutes(self.end - self.start))];
        if self.code != 0 {
            parts.push("It stopped before the end".into());
        }
        let mut all = vec![];
        if !self.changed.is_empty() {
            all.push(count(self.changed.len(), "package updated", "packages updated"));
        }
        if !self.new.is_empty() {
            all.push(format!("{} new", self.new.len()));
        }
        if !self.gone.is_empty() {
            all.push(format!("{} removed", self.gone.len()));
        }
        parts.push(if all.is_empty() { "No package changed".into() } else { all.join(", ") });
        if !self.kept.is_empty() {
            parts.push(format!("{} kept", count(self.kept.len(), "changed settings file", "changed settings files")));
        }
        parts.join(". ")
    }

    /// All packages, a line for each.
    pub fn packages(&self) -> String {
        let mut out: Vec<String> = vec![];
        let mut part = |title: &str, lines: Vec<String>| {
            if !lines.is_empty() {
                out.push(format!("{title}\n{}", lines.join("\n")));
            }
        };
        part("New", self.new.iter().map(|(n, a)| format!("{n}  {a}")).collect());
        part("Removed", self.gone.iter().map(|(n, a)| format!("{n}  {a}")).collect());
        part("Updated", self.changed.iter().map(|(n, a, b)| format!("{n}  {a} to {b}")).collect());
        out.join("\n\n")
    }
}

fn minutes(seconds: i64) -> String {
    match (seconds.max(0) + 30) / 60 {
        0 => "less than a minute".into(),
        1 => "1 minute".into(),
        n if n < 60 => format!("{n} minutes"),
        n => format!("{} h {} min", n / 60, n % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_far_it_is() {
        let tail = base64::engine::general_purpose::STANDARD.encode("Setting up b (2) ...\n");
        let step = |text: &str, upgrade| read_progress(&format!("{text}tail={tail}\nend=1\n"), upgrade).unwrap().step;
        assert_eq!(step("total=0\n", false), "Looking for updates");
        assert_eq!(step("total=23\ngot=5\n", false), "Downloading 5 of 23 packages");
        assert_eq!(step("total=10\nunpacked=5\nready=1\nnow=b:amd64\n", false), "Installing 10 packages, 30% done. Now b");
        assert_eq!(step("total=10\nunpacked=10\nready=11\nnow=b\n", false), "Finishing up");
        assert_eq!(step("total=0\npercent=0\ntotal=812\n", true), "Finding out what the new release changes");
        assert_eq!(step("total=0\npercent=41\ntotal=812\n", true), "Downloading, 41% done");
        assert_eq!(read_progress("total=1\n", false), None);
        assert_eq!(read_progress("", false), None);
    }

    #[test]
    fn says_what_it_did() {
        let mut w = Work::default();
        for l in ["kind=update", "start=0", "kind=upgrade", "was=24.04", "end=1860", "code=0", "changed=bash:amd64 1 2", "new=c:all 3", "gone=d:amd64 4", "kept=/etc/ssh/sshd_config"] {
            let (k, v) = l.split_once('=').unwrap();
            w.read(k, v);
        }
        assert_eq!((w.title(), w.was.as_str()), ("Last Upgrade", "24.04"));
        assert_eq!(w.about("Today 15:00"), "Today 15:00, took 31 minutes. 1 package updated, 1 new, 1 removed. 1 changed settings file kept");
        assert_eq!(w.packages(), "New\nc  3\n\nRemoved\nd  4\n\nUpdated\nbash  1 to 2");
    }

    #[test]
    fn reads_the_sources() {
        let s = Source::read("upgrade\tab12\tdownload.docker.com/linux/ubuntu\tnoble").unwrap();
        assert!(s.by_upgrade && !s.on && s.site == "download.docker.com/linux/ubuntu");
        assert_eq!(Source::read("on\tx"), None);
    }
}
