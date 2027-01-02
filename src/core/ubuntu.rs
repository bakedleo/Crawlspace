//! What Crawlspace asks and does on an Ubuntu server: updates, the standard setup, and the shares
//! in /etc/fstab. Here are the scripts and what their answers mean; net/ubuntu.rs runs them.

use crate::core::apps::{self, App};
use crate::core::create::{zone_now, Setup};
use crate::core::ssh::valid_host;
use crate::core::watch::Space;
use crate::core::work::{self, Source, Work};
use base64::Engine;

const MARK: &str = "# Crawlspace:";

/// How a share does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountState {
    Mounted,
    NotMounted,
    NoAnswer,
}

/// A share in /etc/fstab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub source: String,
    pub target: String,
    pub kind: String,
    pub read_only: bool,
    /// Under a comment of Crawlspace.
    pub ours: bool,
    /// Nothing mounts it but a person.
    pub by_hand: bool,
    pub state: MountState,
}

/// Something in which a server differs from the standard setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Difference {
    GuestAgent,
    NfsSupport,
    SecurityUpdates,
    /// The one it has now.
    TimeZone(String),
    Packages(Vec<String>),
    /// Space in the volume group that no volume uses, in bytes.
    DiskSpace(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub system: String,
    pub ubuntu: bool,
    /// None if apt could not tell.
    pub updates: Option<u32>,
    /// The next release for the long term, such as "26.04.1 LTS", if Ubuntu offers it already.
    pub next: String,
    /// Where packages come from that are not Ubuntu's own, and which of them don't answer.
    pub sources: Vec<String>,
    pub dead: Vec<String>,
    /// The same ones and those that are off, one by one.
    pub from: Vec<Source>,
    /// What the last updates or upgrade by Crawlspace did.
    pub last: Option<Work>,
    /// It is on its way there now.
    pub upgrading: bool,
    pub security: u32,
    /// The package lists could not be fetched, so there may be more.
    pub stale: bool,
    pub restart: bool,
    pub zone: String,
    pub agent: bool,
    /// It is a virtual machine, so the guest agent makes sense.
    pub virtual_machine: bool,
    pub nfs: bool,
    pub auto: bool,
    pub missing: Vec<String>,
    pub unused: u64,
    pub fstab: String,
    pub mounts: Vec<Mount>,
    pub drives: Vec<Space>,
    /// What runs on it that Ubuntu did not bring. None if that is not known.
    pub apps: Option<Vec<App>>,
    /// Something about the last job that is good to know.
    pub note: String,
}

/// Text for the shell in single quotes.
pub(crate) fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn packed(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

/// Asks a server for all of the report. `packages` are the extra ones of the standard setup.
pub fn check_script(packages: &str) -> String {
    let packages: Vec<String> = packages.split_whitespace().map(quoted).collect();
    r#"{
export LC_ALL=C DEBIAN_FRONTEND=noninteractive
. /etc/os-release
echo "system=$PRETTY_NAME"; echo "id=$ID"
has() { [ "$(dpkg-query -W -f '${db:Status-Status}' "$1" 2>/dev/null)" = installed ]; }
if systemctl is-active -q crawlspace-upgrade; then
  # (asking apt now could stop it)
  echo upgrading=1
elif command -v apt-get >/dev/null; then
  # (without that mode apt is content when nothing could be fetched)
  said=$(timeout 300 apt-get -q -o Acquire::http::Timeout=15 -o Acquire::https::Timeout=15 -o Acquire::Retries=4 -o DPkg::Lock::Timeout=120 -o APT::Update::Error-Mode=any update 2>&1 >/dev/null) || {
    # (what others offer may be gone for good, and does not hide Ubuntu's own updates)
    dead=$(printf '%s\n' "$said" | sed -n "s#^[EW]: .*https\?://\([^ ']*\).*#\1#p" | sed 's#/dists/.*##; s#/*$##' | sort -u)
    others=$(printf '%s\n' "$dead" | grep -v '^\([^/]*\.\)\?ubuntu\.com\(/\|$\)' | grep .)
    [ -n "$others" ] && printf '%s\n' "$others" | sed 's/^/dead=/'
    [ -n "$dead" ] && [ "$dead" = "$others" ] || echo stale=1
  }
  apt-get indextargets --format '$(ORIGIN) $(SITE)' 'Created-By: Packages' 2>/dev/null | grep -v -e '^Ubuntu ' -e '//\([^/]*\.\)\?ubuntu\.com\(/\|$\)' | sed 's#^.*://#source=#; s#/*$##' | sort -u
  if list=$(apt-get -s --with-new-pkgs upgrade 2>/dev/null); then
    echo "updates=$(printf '%s\n' "$list" | grep -c '^Inst ')"
    echo "security=$(printf '%s\n' "$list" | grep '^Inst ' | grep -c -e -security)"
  fi
  [ "$(apt-config dump --format '%v' APT::Periodic::Unattended-Upgrade 2>/dev/null)" = 1 ] && has unattended-upgrades && echo auto=1
  has nfs-common && echo nfs=1
  has qemu-guest-agent && echo agent=1
  for p in @PACKAGES@; do has "$p" || echo "missing=$p"; done
  command -v do-release-upgrade >/dev/null && timeout 60 do-release-upgrade -c 2>/dev/null | sed -n "s/^New release '\(.* LTS\)' available.*/next=\1/p"
fi
systemd-detect-virt -q --vm && echo vm=1
[ -e /var/run/reboot-required ] && echo restart=1
echo "zone=$(timedatectl show -p Timezone --value 2>/dev/null)"
root=$(findmnt -no SOURCE /)
if command -v lvs >/dev/null && group=$(lvs --noheadings -o vg_name "$root" 2>/dev/null); then
  echo "unused=$(vgs --noheadings --nosuffix --units b -o vg_free $group 2>/dev/null | tr -d ' ')"
fi
[ -e /var/lib/crawlspace/last ] && sed 's/^/last./' /var/lib/crawlspace/last
[ "$ID" = ubuntu ] && {
@SOURCES@
}
command -v python3 >/dev/null && {
@APPS@
}
@WATCH@echo end=1
} </dev/null
"#
    .replace("@SOURCES@", &sources("list"))
    .replace("@APPS@", &apps::list_script())
    .replace("@PACKAGES@", &packages.join(" "))
    .replace("@WATCH@", &format!("{MOUNTED}\n{WATCH}"))
}

/// Asks only for the shares and the drives, which is quick. The answer is a report, too.
pub fn watch_script() -> String {
    format!("{{\nexport LC_ALL=C\n{MOUNTED}\n{WATCH}echo end=1\n}} </dev/null\n")
}

const WATCH: &str = r#"echo "fstab=$(base64 -w0 /etc/fstab)"
findmnt --fstab -rn -t nfs,nfs4,cifs -o TARGET | while read -r t; do
  d=$(printf '%b' "$t")
  # (this also makes systemd mount what is only mounted when used)
  timeout -k 1 8 stat -t "$d/." >/dev/null 2>&1; r=$?
  if [ $r -ge 124 ]; then s=dead
  elif mounted "$d"; then if [ $r = 0 ]; then s=on; else s=dead; fi
  else s=off; fi
  echo "mount=$s $t"
done
df -lB1 -x tmpfs -x devtmpfs -x squashfs -x overlay -x efivarfs -x iso9660 -x udf -x vfat --output=used,avail,target 2>/dev/null | tail -n +2 | while read -r u a t; do echo "drive=$u $a $t"; done
"#;

/// None if the answer is not whole.
pub fn read_report(text: &str) -> Option<Report> {
    let mut r = Report::default();
    let (mut states, mut found, mut whole) = (vec![], vec![], false);
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k {
            "system" => r.system = v.chars().take(60).collect(),
            "id" => r.ubuntu = v == "ubuntu",
            "updates" => r.updates = v.parse().ok(),
            "security" => r.security = v.parse().unwrap_or(0),
            "next" => r.next = v.chars().filter(|c| c.is_ascii_alphanumeric() || " .".contains(*c)).take(30).collect(),
            "source" => r.sources.push(v.into()),
            "dead" => r.dead.push(v.into()),
            "from" => r.from.extend(Source::read(v)),
            k if k.starts_with("last.") => r.last.get_or_insert_with(Work::default).read(&k[5..], v),
            "upgrading" => r.upgrading = true,
            "stale" => r.stale = true,
            "restart" => r.restart = true,
            "zone" => r.zone = v.into(),
            "agent" => r.agent = true,
            "vm" => r.virtual_machine = true,
            "nfs" => r.nfs = true,
            "auto" => r.auto = true,
            "missing" => r.missing.push(v.into()),
            "unused" => r.unused = v.parse().unwrap_or(0),
            "fstab" => r.fstab = String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(v).ok()?).into_owned(),
            "mount" => states.extend(v.split_once(' ').map(|(s, t)| (t.to_string(), s.to_string()))),
            "drive" => {
                let mut p = v.splitn(3, ' ').map(str::trim);
                if let (Some(Ok(used)), Some(Ok(free)), Some(at)) = (p.next().map(str::parse::<u64>), p.next().map(str::parse::<u64>), p.next()) {
                    // (what only root may fill is not free)
                    r.drives.push(Space { name: at.into(), used, total: used + free });
                }
            }
            "app" => found.extend(apps::read(v)),
            "apps" => r.apps = Some(std::mem::take(&mut found)),
            "end" => whole = true,
            _ => {}
        }
    }
    r.apps.iter_mut().for_each(|a| apps::sort(a));
    r.mounts = mounts(&r.fstab);
    for m in &mut r.mounts {
        m.state = match states.iter().find(|(t, _)| *t == m.target || unescaped(t) == unescaped(&m.target)).map(|(_, s)| s.as_str()) {
            Some("on") => MountState::Mounted,
            Some("dead") => MountState::NoAnswer,
            _ => MountState::NotMounted,
        };
    }
    whole.then_some(r)
}

impl Report {
    pub fn differences(&self, s: &Setup) -> Vec<Difference> {
        let mut d = vec![];
        if !self.ubuntu || self.upgrading {
            return d;
        }
        if self.virtual_machine && !self.agent {
            d.push(Difference::GuestAgent);
        }
        if !self.nfs {
            d.push(Difference::NfsSupport);
        }
        if s.security_updates && !self.auto {
            d.push(Difference::SecurityUpdates);
        }
        if !s.time_zone.is_empty() && zone_now(&s.time_zone) != zone_now(&self.zone) {
            d.push(Difference::TimeZone(self.zone.clone()));
        }
        if !self.missing.is_empty() {
            d.push(Difference::Packages(self.missing.clone()));
        }
        // (a little is always left)
        if self.unused >= 1 << 30 {
            d.push(Difference::DiskSpace(self.unused));
        }
        d
    }

    /// What the button for the next release does. `snapshot`: None if it is not on Proxmox.
    pub fn about_next(&self, snapshot: Option<bool>) -> String {
        let first = match snapshot {
            Some(true) => "First a snapshot, then all updates.",
            Some(false) => "There will be no snapshot, because that is turned off. All updates come first.",
            None => "It is not on Proxmox, so there will be no snapshot: make a backup first. All updates come first.",
        };
        let others = match &self.sources[..] {
            [] => String::new(),
            all => format!(". Ubuntu turns off the sources that are not its own: {}. Crawlspace turns each one on again afterwards, if it has something for the new release", all.join(", ")),
        };
        // (Ubuntu itself knows exactly, but says so only after the updates and the restart)
        let little: Vec<String> = [("/", 5u64 << 30, "5 GB"), ("/boot", 400 << 20, "400 MB")]
            .iter()
            .filter_map(|(at, need, text)| {
                let d = self.drives.iter().find(|d| d.name == *at)?;
                let free = d.total.saturating_sub(d.used);
                (free < *need).then(|| format!("Only {} are free at {at}, and an upgrade often needs {text}. ", crate::core::machines::size(free)))
            })
            .collect();
        let room = match little.is_empty() {
            true => String::new(),
            false if self.unused >= 1 << 30 && little[0].contains("at /,") => format!("{}Apply Unused Disk Space below first. ", little.concat()),
            false => format!("{}Make room first. ", little.concat()),
        };
        format!("{room}{first} It takes up to an hour and ends with a restart. Settings files that somebody changed stay{others}")
    }

    /// The card about its updates: a title, and what else there is to say.
    pub fn about(&self) -> (String, String) {
        if self.upgrading {
            return ("Upgrading".into(), "The upgrade to a new release is running. Don't turn it off".into());
        }
        let title = match self.updates {
            None => "Updates Not Listed".to_string(),
            Some(0) => "Up to Date".into(),
            Some(n) => count(n as usize, "Update"),
        };
        let mut parts = vec![];
        if self.updates.is_none() {
            parts.push("The updates could not be listed. Open SSH and run sudo apt upgrade to see why".into());
        }
        parts.extend(for_security(self.updates.unwrap_or(0), self.security));
        if self.stale {
            parts.push("The package lists could not be fetched, so there may be more".into());
        }
        if !self.dead.is_empty() {
            parts.push(format!("{} gave nothing. If it is a source that you no longer need, take it out of /etc/apt", self.dead.join(" and ")));
        }
        if let Some(d) = self.drives.iter().max_by_key(|d| d.percent()).filter(|d| d.percent() >= 70) {
            parts.push(format!("The disk at {} is {}% full", d.name, d.percent()));
        }
        if self.restart {
            parts.push("A restart finishes the last update".into());
        }
        match self.mounts.iter().filter(|m| m.state != MountState::Mounted).count() {
            0 => {}
            1 => parts.push("1 share is not mounted".into()),
            n => parts.push(format!("{n} shares are not mounted")),
        }
        (title, parts.join(". "))
    }

    /// In what it differs from the standard setup, in one line.
    pub fn about_setup(&self, s: &Setup) -> String {
        let titles: Vec<String> = self.differences(s).iter().map(|d| d.title().to_lowercase().replace("nfs", "NFS")).collect();
        match titles.len() {
            0 => "It has all of it".into(),
            1 => format!("1 thing differs: {}", titles[0]),
            n => format!("{n} things differ: {}", titles.join(", ")),
        }
    }

    /// The package sources besides Ubuntu's own, in one line.
    pub fn about_sources(&self) -> String {
        let off = self.from.iter().filter(|s| !s.on).count();
        let all = self.from.len();
        let off = match off {
            0 if all == 1 => "and it is on".to_string(),
            0 => "and all are on".into(),
            n if n == all && n == 1 => "and it is off".into(),
            1 => "1 of them is off".into(),
            n => format!("{n} of them are off"),
        };
        format!("{all} besides Ubuntu's own, {off}")
    }
}

/// "1 Update" or "12 Updates".
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn for_security(updates: u32, security: u32) -> Option<String> {
    Some(match (updates, security) {
        (0, _) | (_, 0) => return None,
        (1, _) => "It is for security".into(),
        (n, s) if s >= n => "All of them for security".into(),
        (_, s) => format!("{s} of them for security"),
    })
}

/// The card above the machines, for all servers of which something is known: a title and a line.
pub fn summary(all: &[&Report]) -> (String, String) {
    let sum = |f: fn(&Report) -> u32| all.iter().map(|r| f(r)).sum::<u32>();
    let updates = sum(|r| r.updates.unwrap_or(0));
    let on = all.iter().filter(|r| r.updates > Some(0)).count();
    let title = if updates == 0 { "No Updates".into() } else { format!("{} on {}", count(updates as usize, "Update"), count(on, "Server")) };
    let mut parts: Vec<String> = for_security(updates, sum(|r| r.security)).into_iter().collect();
    match all.iter().filter(|r| r.restart).count() {
        0 => {}
        1 => parts.push("1 server needs a restart to finish the last ones".into()),
        n => parts.push(format!("{n} servers need a restart to finish the last ones")),
    }
    (title, parts.join(". "))
}

impl Difference {
    pub fn title(&self) -> &'static str {
        match self {
            Difference::GuestAgent => "Guest Agent",
            Difference::NfsSupport => "NFS Support",
            Difference::SecurityUpdates => "Security Updates",
            Difference::TimeZone(_) => "Time Zone",
            Difference::Packages(_) => "Extra Packages",
            Difference::DiskSpace(_) => "Unused Disk Space",
        }
    }

    /// What Apply does.
    pub fn change(&self, s: &Setup) -> String {
        match self {
            Difference::GuestAgent => "Installs qemu-guest-agent, which tells Proxmox the address".into(),
            Difference::NfsSupport => "Installs nfs-common, which shares from TrueNAS need".into(),
            Difference::SecurityUpdates => "Ubuntu installs them by itself every day, without a restart".into(),
            Difference::TimeZone(now) => format!("Changes it from {} to {}", if now.is_empty() { "unknown" } else { now }, zone_now(&s.time_zone)),
            Difference::Packages(p) => format!("Installs {}", p.join(", ")),
            Difference::DiskSpace(n) => format!("Makes the system's volume {} larger. This can't be undone", crate::core::machines::size(*n)),
        }
    }

    /// Runs as root on the server.
    pub fn script(&self, s: &Setup) -> String {
        let install = |p: &str| format!("export DEBIAN_FRONTEND=noninteractive; apt='apt-get -q -y -o Acquire::http::Timeout=15 -o Acquire::https::Timeout=15 -o Acquire::Retries=4 -o DPkg::Lock::Timeout=900'; $apt update >&2; $apt install {p} >&2 || exit 1");
        let what = match self {
            // (the agent's service starts by itself where Proxmox offers its device)
            Difference::GuestAgent => install("qemu-guest-agent") + "; systemctl start qemu-guest-agent 2>/dev/null || true",
            Difference::NfsSupport => install("nfs-common"),
            Difference::SecurityUpdates => install("unattended-upgrades") + r#"; printf 'APT::Periodic::Update-Package-Lists "1";\nAPT::Periodic::Unattended-Upgrade "1";\n' > /etc/apt/apt.conf.d/20auto-upgrades"#,
            Difference::TimeZone(_) => {
                let z = quoted(zone_now(&s.time_zone));
                // (small images come without the zones)
                format!("[ -e /usr/share/zoneinfo/Etc/UTC ] || {{ {}; }}\n[ -f /usr/share/zoneinfo/{z} ] || exit 45\ntimedatectl set-timezone {z}", install("tzdata"))
            }
            Difference::Packages(p) => install(&p.iter().map(|p| quoted(p)).collect::<Vec<_>>().join(" ")),
            Difference::DiskSpace(_) => r#"lvextend -r -l +100%FREE "$(findmnt -no SOURCE /)" >&2"#.into(),
        };
        format!("{{ {what}\n}} </dev/null\n")
    }
}

/// Uses the room that a disk got in Proxmox: its last partition, then what is in there.
pub fn grow_script(slot: &str) -> String {
    format!("slot={}\n{}", quoted(slot), r#"{
say() { echo "$*" >&2; }
disk=$(readlink -e /dev/disk/by-id/*drive-$slot | head -n 1)
root=$(findmnt -no SOURCE /)
# (the first disk, if the machine shows no names)
[ -n "$disk" ] || { [ "${slot%[1-9]*}" = "$slot" ] && disk=/dev/$(lsblk -snro NAME,TYPE "$root" | awk '$2=="disk"{print $1; exit}'); }
[ -b "$disk" ] || { say "no disk for $slot"; exit 58; }
name=${disk##*/}
[ -e /sys/class/block/$name/device/rescan ] && echo 1 >/sys/class/block/$name/device/rescan
last=$(for p in /sys/class/block/$name/$name*/start; do [ -e $p ] && echo "$(cat $p) $(basename $(dirname $p))"; done | sort -n | tail -n 1 | cut -d' ' -f2)
at=$disk
if [ -n "$last" ]; then
  at=/dev/$last
  # (it says with 1 that there is nothing to do)
  said=$(growpart "$disk" "$(cat /sys/class/block/$last/partition)" 2>&1); code=$?
  say "$said"
  [ $code = 0 ] || [[ "$said" = *NOCHANGE* ]] || exit 58
  udevadm settle -t 10
fi
grow() {
  on=$(findmnt -rno TARGET -S "$1" | head -n 1)
  [ -n "$on" ] || return 0
  case $(blkid -o value -s TYPE "$1") in
    ext*) resize2fs "$1" >&2 ;;
    xfs) xfs_growfs "$on" >&2 ;;
    btrfs) btrfs filesystem resize max "$on" >&2 ;;
  esac
}
if [ "$(blkid -p -o value -s TYPE "$at")" = LVM2_member ]; then
  pvresize "$at" >&2 || exit 58
  group=$(pvs --noheadings -o vg_name "$at" | tr -d ' ')
  all=$(lvs --noheadings -o lv_path "$group" | tr -d ' ')
  to=$(lvs --noheadings -o lv_path "$root" 2>/dev/null | tr -d ' ')
  # (the system's volume, or the only one there)
  echo "$all" | grep -qxF "$to" || to=$([ "$(echo "$all" | wc -l)" = 1 ] && echo "$all")
  [ -z "$to" ] || [ "$(vgs --noheadings --nosuffix --units b -o vg_free "$group" | tr -d ' ')" = 0 ] || lvextend -r -l +100%FREE "$to" >&2 || exit 58
else
  grow "$at" || exit 58
fi
} </dev/null
"#)
}

pub const UPDATE_RUNS: i32 = 40;

/// Runs sources.py on the server. Its arguments are fixed words, an id and a shell variable.
fn sources(what: &str) -> String {
    format!("python3 -I - {what} <<'CRAWLSPACE'\n{}CRAWLSPACE", include_str!("sources.py"))
}

/// Turns the sources that an upgrade turned off on again, where they have something for this release.
pub fn back_script() -> String {
    format!("{{\n. /etc/os-release\n[ \"$ID\" = ubuntu ] || exit 0\n{}\n}}\n", sources("back \"$VERSION_CODENAME\""))
}

/// Turns one source on again. The codes for `why` come from sources.py.
pub fn source_script(id: &str) -> String {
    let id: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    format!("{{\n. /etc/os-release\nexec >&2\n{}\n}}\n", sources(&format!("on '{id}' \"$VERSION_CODENAME\"")))
}

/// Installs all updates. systemd runs them, so that they also end well when the connection or
/// the PC goes away in between.
/// `full`: also those that remove another package, which the next release asks for.
/// `after`: they belong to the upgrade that was just done, and to what is told about it.
pub fn update_script(full: bool, after: bool) -> String {
    r#"{
systemctl is-active -q crawlspace-update && exit 40
systemctl is-active -q crawlspace-upgrade && exit 40
job=/var/lib/crawlspace/job.sh; mkdir -p /var/lib/crawlspace
(umask 077; cat >$job) <<'JOB'
  @BEGIN@
  apt="apt-get -q -y -o Acquire::http::Timeout=15 -o Acquire::https::Timeout=15 -o Acquire::Retries=4 -o DPkg::Lock::Timeout=900 -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold"
  { $apt update; $apt @HOW@; } >/var/log/crawlspace-update.log 2>&1
  code=$?
  @END@
  exit $code
JOB
systemd-run -q --unit=crawlspace-update --collect --wait --setenv=DEBIAN_FRONTEND=noninteractive --setenv=LC_ALL=C.UTF-8 /bin/bash $job
r=$?
[ $r = 0 ] || tail -n 25 /var/log/crawlspace-update.log >&2
exit $r
} </dev/null
"#
    .replace("@BEGIN@", if after { work::GO_ON } else { work::BEGIN })
    .replace("@END@", work::END)
    .replace("@HOW@", if full { "dist-upgrade" } else { "--with-new-pkgs upgrade" })
}

/// Starts Ubuntu's own upgrade to the next release and comes back at once. How it ended is in a
/// file, as the connection can drop meanwhile. (needrestart would restart it halfway.)
pub fn upgrade_script() -> String {
    r#"{
systemctl is-active -q crawlspace-upgrade && exit 0
systemctl is-active -q crawlspace-update && exit 40
command -v do-release-upgrade >/dev/null || exit 41
rm -f /var/lib/crawlspace-upgrade
job=/var/lib/crawlspace/job.sh; mkdir -p /var/lib/crawlspace
(umask 077; cat >$job) <<'JOB'
  @BEGIN@
  echo kind=upgrade >>$d/doing
  (. /etc/os-release; echo "was=$VERSION_ID" >>$d/doing; echo $VERSION_ID >$d/was)
  do-release-upgrade -f DistUpgradeViewNonInteractive -m server >/var/log/crawlspace-upgrade.log 2>&1
  code=$?
  @END@
  echo $code >/var/lib/crawlspace-upgrade
JOB
systemd-run -q --unit=crawlspace-upgrade --collect --setenv=HOME=/root --setenv=LC_ALL=C.UTF-8 --setenv=PYTHONUNBUFFERED=1 --setenv=DEBIAN_FRONTEND=noninteractive --setenv=NEEDRESTART_SUSPEND=1 /bin/bash $job || exit 1
} </dev/null
"#
    .replace("@BEGIN@", work::GO_ON)
    .replace("@END@", work::END)
}

/// How far it is, and which release this is.
pub const UPGRADE_STATE: &str = r#"{
. /etc/os-release; echo "release=$VERSION_ID"
if systemctl is-active -q crawlspace-upgrade; then echo state=on; echo "was=$(cat /var/lib/crawlspace/was 2>/dev/null)"
elif [ -e /var/lib/crawlspace-upgrade ]; then echo "state=$(cat /var/lib/crawlspace-upgrade)"
else echo state=gone; fi
[ -e /var/run/reboot-required ] && echo restart=1
main=/var/log/dist-upgrade/main.log; log=/var/log/crawlspace-upgrade.log
# (what is older is of another upgrade. The last error is always that it gave up, so not that one)
[ $main -nt /var/lib/crawlspace/was ] && awk '
  /^[0-9-]+ [0-9:,]+ [A-Z]+ / { if (keep) last=text; keep=0 }
  / ERROR / && !/view\.abort called|apport|self\.prepare\(\) failed/ { keep=1; text=$0; next }
  keep { text=text " " $0 }
  END { if (keep) last=text; if (last) print "error=" substr(last, 1, 700) }' $main
if [ -e /var/lib/crawlspace-upgrade ] && [ "$(cat /var/lib/crawlspace-upgrade)" != 0 ]; then
  echo "said=$(tail -c 5000 $log | tr '\r' '\n' | grep -v -e '^[[:space:]]*$' -e '^fetched ' -e '^(Reading' | tail -n 3 | cut -c1-300 | tr '\n' ' ')"
  # (the upgrader does not begin while these have an update)
  grep -q 'install all available updates' $log && echo "waiting=$(python3 -c '
import apt
print(*[p.name for p in apt.Cache() if p.is_upgradable and "Phased-Update-Percentage" not in p.candidate.record][:8])' 2>/dev/null)"
fi
echo end=1
} </dev/null
"#;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Upgrade {
    pub release: String,
    /// The release that a running upgrade started from, if it is known.
    pub was: String,
    pub running: bool,
    /// How it ended. None: it did not say.
    pub code: Option<i32>,
    pub restart: bool,
    pub error: String,
    /// The last lines that it wrote, if it stopped.
    pub said: String,
    /// Packages with an update that could not be installed, which it does not begin with.
    pub waiting: String,
}

impl Upgrade {
    /// Why it stopped, in whole sentences.
    pub fn reason(&self) -> String {
        if !self.waiting.is_empty() {
            return format!("These packages have an update that Ubuntu did not install: {}. They may be held. Open SSH and look with apt-mark showhold and sudo apt full-upgrade.", self.waiting.replace(' ', ", "));
        }
        let said = if self.error.is_empty() { &self.said } else { &self.error };
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        match said.trim_end_matches("(None)").trim().trim_end_matches('.') {
            "" => "Logs in /var/log/dist-upgrade on the server say why.".into(),
            s => format!("Ubuntu says: {s}."),
        }
    }
}

pub fn read_upgrade(text: &str) -> Option<Upgrade> {
    let mut u = Upgrade::default();
    let mut whole = false;
    for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
        match k {
            "release" => u.release = v.trim().into(),
            "was" => u.was = v.trim().into(),
            "state" => (u.running, u.code) = (v == "on", v.trim().parse().ok()),
            "restart" => u.restart = true,
            // ("2026-12-31 10:00:00,123 ERROR what is wrong")
            "error" => u.error = v.split_once(" ERROR ").map_or("", |e| e.1).trim().trim_matches('\'').into(),
            "said" => u.said = v.trim().into(),
            "waiting" => u.waiting = v.trim().into(),
            "end" => whole = true,
            _ => {}
        }
    }
    whole.then_some(u)
}

// ---------------------------------------------------------------- fstab

/// fstab writes a space as \040.
fn unescaped(s: &str) -> String {
    s.replace(r"\040", " ").replace(r"\x20", " ").replace(r"\011", "\t").replace(r"\134", "\\")
}

fn fields(line: &str) -> Option<(&str, &str, &str, &str)> {
    let mut f = line.split_whitespace();
    let first = f.next().filter(|s| !s.starts_with('#'))?;
    Some((first, f.next()?, f.next()?, f.next().unwrap_or("defaults")))
}

pub fn mounts(fstab: &str) -> Vec<Mount> {
    let lines: Vec<&str> = fstab.lines().collect();
    let mut out = vec![];
    for (i, line) in lines.iter().enumerate() {
        let Some((source, target, kind, options)) = fields(line) else { continue };
        if matches!(kind, "nfs" | "nfs4" | "cifs") {
            let ours = i > 0 && lines[i - 1].starts_with(MARK);
            out.push(Mount { source: source.into(), target: target.into(), kind: kind.into(), read_only: options.split(',').any(|o| o == "ro"), ours, by_hand: options.split(',').any(|o| o == "noauto") && !options.contains("x-systemd.automount"), state: MountState::NotMounted });
        }
    }
    out
}

/// The share that the user describes: the NAS, the folder there, and the name under /mnt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Share {
    pub server: String,
    pub path: String,
    pub name: String,
    pub read_only: bool,
}

impl Share {
    pub fn target(&self) -> String {
        format!("/mnt/{}", self.name)
    }

    fn source(&self) -> String {
        format!("{}:{}", self.server, self.path.trim_end_matches('/'))
    }

    fn line(&self, target: &str) -> String {
        let ro = if self.read_only { "ro," } else { "" };
        format!("{}  {target}  nfs  defaults,{ro}_netdev,nofail,x-systemd.automount  0  0", self.source().replace(' ', r"\040"))
    }

    pub fn problem(&self) -> Option<&'static str> {
        let plain = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if !valid_host(&self.server) || crate::core::settings::is_ip(&self.server) || self.server.contains(':') {
            Some("Type the name or address of the NAS, such as truenas.home.arpa.")
        } else if !self.path.starts_with('/') || self.path.len() < 2 || !self.path.split('/').all(|p| p != ".." && p.split(' ').all(plain)) {
            Some("Type the whole path of the share on the NAS, such as /mnt/tank/videos.")
        } else if self.name.is_empty() || self.name.starts_with(['.', '-']) || !plain(&self.name) {
            Some("Type a name for it on the server, such as videos. It appears as /mnt/videos.")
        } else {
            None
        }
    }
}

/// A name for the folder of a share, from the name of its dataset.
pub fn folder_for(name: &str, used: impl Fn(&str) -> bool) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect();
    let plain = plain.trim_matches(['.', '-']);
    let first = if plain.is_empty() { "share" } else { plain };
    std::iter::once(first.to_string()).chain((2..).map(|i| format!("{first}-{i}"))).find(|n| !used(n)).unwrap()
}

/// Adds the share at the end of the file.
pub fn add(fstab: &str, s: &Share) -> Result<String, String> {
    if let Some(p) = s.problem() {
        return Err(p.into());
    }
    let target = s.target();
    if fstab.lines().filter_map(fields).any(|f| f.1.trim_end_matches('/') == target) {
        return Err(format!("There is a line for {target} already. Pick another name."));
    }
    let mut out = fstab.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out + &format!("{MARK} {}\n{}\n", s.name, s.line(&target)))
}

/// Points the folder of a line at another share. Whoever wrote the line, it is ours then.
pub fn replace(fstab: &str, target: &str, s: &Share) -> Option<String> {
    let lines: Vec<&str> = fstab.split_inclusive('\n').collect();
    let i = line_of(&lines, target)?;
    let marked = i > 0 && lines[i - 1].starts_with(MARK);
    let new = format!("{MARK} {}\n{}\n", unescaped(target).rsplit('/').next().unwrap_or_default(), s.line(target));
    Some(lines[..i - marked as usize].iter().copied().chain([new.as_str()]).chain(lines[i + 1..].iter().copied()).collect())
}

/// Takes out a share, whoever added it, with the comment that Crawlspace put above it.
pub fn remove(fstab: &str, target: &str) -> Option<String> {
    let lines: Vec<&str> = fstab.split_inclusive('\n').collect();
    let i = line_of(&lines, target)?;
    let marked = i > 0 && lines[i - 1].starts_with(MARK);
    Some(lines[..i - marked as usize].iter().chain(&lines[i + 1..]).copied().collect())
}

/// What to say when the folder of a share that was removed is still there.
pub fn left_over(answer: &str, target: &str) -> Option<String> {
    let t = unescaped(target);
    let own: Vec<&str> = answer.lines().filter_map(|l| l.strip_prefix("own=")).collect();
    let Some(left) = answer.lines().find_map(|l| l.strip_prefix("left=")) else {
        // (another share is there now)
        return (!own.is_empty()).then(|| format!("The new share is there. Under it, the folder {t} has files of its own on this server's disk: {}. An app saved them while no share was mounted. They stay, but nobody sees them while the share is there.", own.join(", ")));
    };
    match left.trim() {
        "files" => Some(format!("The share is removed, but the folder {t} stays, because it has files of its own on this server: {}. They were hidden under the share. Look at them by SSH before you mount something there again.", own.join(", "))),
        _ => Some(format!("The share is removed, but the folder {t} stays, because the server still uses it. It is empty, so a new share can go there.")),
    }
}

/// The line of a share with the comment of Crawlspace above it, as they are in the file.
pub fn lines_of(fstab: &str, target: &str) -> String {
    let lines: Vec<&str> = fstab.split_inclusive('\n').collect();
    let Some(i) = line_of(&lines, target) else { return String::new() };
    let marked = i > 0 && lines[i - 1].starts_with(MARK);
    lines[i - marked as usize..=i].concat().trim_end().to_string() + "\n"
}

/// The file with such lines again.
pub fn put_back(fstab: &str, lines: &str) -> String {
    let end = if fstab.is_empty() || fstab.ends_with('\n') { "" } else { "\n" };
    format!("{fstab}{end}{lines}")
}

fn line_of(lines: &[&str], target: &str) -> Option<usize> {
    lines.iter().position(|l| fields(l).is_some_and(|f| f.1 == target && matches!(f.2, "nfs" | "nfs4" | "cifs")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Add,
    /// Stops when the share does not answer, or when something uses it.
    Remove,
    /// Also then: without a wait for the NAS or for whoever uses it.
    ForceRemove,
    Replace,
    /// Takes the old one off like `ForceRemove`, once the new one could be opened.
    ForceReplace,
    /// It was there before, so the line stays also when the share does not answer yet.
    PutBack,
}

/// Whether a share is mounted at a folder now, by the list of the kernel: findmnt looks at the
/// folder itself, and hangs when the NAS is off.
const MOUNTED: &str = r#"mounted() { T=$(printf %s "$1" | sed 's/ /\\040/g') awk '$5 == ENVIRON["T"] { for (i = 7; i < NF; i++) if ($i == "-") { if ($(i + 1) ~ /^(nfs|nfs4|cifs)$/) f = 1; break } } END { exit !f }' /proc/self/mountinfo; }"#;

/// What a share that is gone can hold up. A program that waits for one can sometimes not even be
/// ended, so nothing here waits for any longer than it says, and nothing asks systemd while a share
/// hangs: it looks at each folder in fstab when it reads that again, and takes no SSH meanwhile.
const CAREFUL: &str = r#"export LC_ALL=C; log=$(mktemp)
say() { echo "step=$1"; }
# (its output goes to a file, as ssh waits for whoever has the pipe)
lim() {
  local s=$1 n=0 p; shift; : >"$log"; "$@" </dev/null >"$log" 2>&1 & p=$!
  while kill -0 $p 2>/dev/null; do
    if [ $n -ge $((s * 10)) ]; then kill -KILL $p 2>/dev/null; echo "no end after $s s: $1" >&2; return 124; fi
    sleep 0.1; n=$((n + 1))
  done
  wait $p; n=$?; [ $n = 0 ] || cat "$log" >&2; return $n
}
# (kind and address of what is mounted there)
from() { T=$(printf %s "$1" | sed 's/ /\\040/g') awk '$5 == ENVIRON["T"] { for (i = 7; i < NF; i++) if ($i == "-") { if ($(i + 1) ~ /^(nfs|nfs4|cifs)$/) { a = ""; n = split($NF, o, ","); for (j = 1; j <= n; j++) if (o[j] ~ /^addr=/) a = substr(o[j], 6); l = $(i + 1) " " a } break } } END { print l }' /proc/self/mountinfo; }
gone() {
  local f a p=2049; f=$(from "$1"); [ -n "$f" ] || return 1
  a=${f#* }; [ "${f%% *}" = cifs ] && p=445
  # (first without a look at the folder)
  if [ -n "$a" ]; then lim 5 bash -c 'exec 3<>"/dev/tcp/$0/$1"' "$a" $p 2>/dev/null || return 0; fi
  lim 8 stat -t "$1/." 2>/dev/null && return 1
  [ $? = 124 ] && return 0
  grep -qi stale "$log" || return 1
  # (it can be so for a moment after a change on the NAS)
  sleep 3; lim 8 stat -t "$1/." 2>/dev/null && return 1
  [ $? = 124 ] || grep -qi stale "$log"
}
# (-f ends what waits for the NAS, -l takes the folder away at once, -i and -c ask nobody)
detach() { local n; for n in 1 2 3; do mounted "$1" || return 0; lim 10 umount -i -c $2 -l "$1"; done; ! mounted "$1"; }
halt() { lim 20 systemctl stop "$auto" && return; lim 5 systemctl kill -s KILL "$unit"; lim 20 systemctl stop "$auto"; }
# (also by what mounts it when it is used)
covered() { T=$(printf %s "$1" | sed 's/ /\\040/g') awk '$5 == ENVIRON["T"] { f = 1 } END { exit !f }' /proc/self/mountinfo; }
# (nobody can save anything in it, not even root, so an app does not fill the disk of the server
# while there is no share. One can still be mounted there)
shut() { [ -d "$1" ] && ! covered "$1" && [ -z "$(ls -A "$1")" ] && chattr +i "$1" 2>/dev/null; }
# (what apps made in the folder on the server's own disk while there was no share. Empty folders go,
# files stay; nothing is touched while anything is mounted there)
tidy() { [ -d "$1" ] && ! covered "$1" && lim 20 find "$1" -xdev -mindepth 1 -type d -empty -delete; }
own() { [ -d "$t" ] && ! covered "$t" && ls -A "$t" | head -n 5 | sed 's/^/own=/'; }
# (whether the same share is there, for "rw" or "ro" alone)
same() { T=$(printf %s "$t" | sed 's/ /\\040/g') S=$(printf %s "$1" | sed 's/ /\\040/g') awk -v m="$2" '$5 == ENVIRON["T"] { f = 0; for (i = 7; i < NF; i++) if ($i == "-") { split($6, a, ","); split($NF, b, ","); f = $(i + 1) ~ /^nfs4?$/ && $(i + 2) == ENVIRON["S"] && (m == "" || a[1] == m && b[1] == m); break } } END { exit !f }' /proc/self/mountinfo; }
# (the programs that have something open in it, without a look into the folder itself)
users() {
  local l p c
  for l in /proc/[0-9]*/cwd /proc/[0-9]*/fd/*; do
    case "$(readlink "$l" 2>/dev/null)" in "$t"|"$t"/*) p=${l#/proc/}; p=/proc/${p%%/*}; c=$(cat $p/comm)
      case $c in bash|sh|zsh|fish) echo "the terminal of $(stat -c %U $p)" ;; *) echo "$c" ;; esac ;; esac
  done 2>/dev/null | sort -u | head -n 5 | sed 's/^/busy=/'
}
# the other shares that are gone
others() {
  awk '{ for (i = 7; i < NF; i++) if ($i == "-") { if ($(i + 1) ~ /^(nfs|nfs4|cifs)$/) print $5; break } }' /proc/self/mountinfo | sort -u | while read -r o; do
    o=$(printf '%b' "$o"); [ "$o" = "$t" ] || ! gone "$o" || printf '%s\n' "$o"
  done
}
# (systemd looks at the folder of each share then, and takes no SSH while one of them hangs)
reload() { say "Looking at the other shares"; [ -z "$(others)" ] || return 1; say "Telling the system about it"; lim 100 systemctl daemon-reload; }
# (without systemd until the next change or start, if it can't be told)
on() {
  if reload; then say "Mounting it"; mkdir -p "$t"; lim 45 systemctl start "$auto" && lim 40 stat -t "$t/." && mounted "$t" && return
  else say "Mounting it"; mkdir -p "$t"; fi
  mounted "$t" || lim 60 mount "$t"; mounted "$t"
}
back() { cp -p /etc/fstab.before-crawlspace /etc/fstab; reload; }"#;

/// Installs what mounts NFS shares, where it is missing.
const NFS: &str = r#"if ! command -v mount.nfs >/dev/null; then
  export DEBIAN_FRONTEND=noninteractive; apt="apt-get -q -y -o Acquire::http::Timeout=15 -o Acquire::https::Timeout=15 -o Acquire::Retries=4 -o DPkg::Lock::Timeout=300"
  $apt update >&2; $apt install nfs-common >&2 || exit 33
fi"#;

/// Replaces /etc/fstab if it is still `old`. The file is checked first, the one before is kept as
/// /etc/fstab.before-crawlspace, and put back when the share can't be mounted. It says what it does
/// in lines that begin with "step=".
pub fn fstab_script(old: &str, new: &str, change: Change, target: &str) -> String {
    let nfs = if change == Change::Add { NFS } else { "" };
    // (a line less can't be a mistake, and that check looks into every share)
    let check = if matches!(change, Change::Remove | Change::ForceRemove) {
        ""
    } else {
        r#"lim 20 findmnt --verify --tab-file "$new"; good=$?
if [ $good != 0 ] && [ $good != 124 ] && lim 20 findmnt --verify; then rm -f "$new"; exit 31; fi"#
    };
    // (a new share by this name starts with a folder of its own)
    const EMPTY: &str = r#"lim 5 systemctl stop --no-block "$unit"
if covered "$t"; then echo left=busy
elif [ -d "$t" ]; then
  tidy "$t"
  if [ -n "$(ls -A "$t")" ]; then echo left=files; own
  else chattr -i "$t" 2>/dev/null; rmdir "$t" 2>/dev/null || echo left=busy; fi
fi"#;
    let (before, after) = match change {
        Change::Add => (
            r#"made=0; if [ ! -e "$t" ]; then mkdir -p "$t" || exit 1; made=1; fi
tidy "$t"; [ -z "$(ls -A "$t")" ] || exit 34"#
                .to_string(),
            r#"if ! on; then
  journalctl -q -u "$unit" -n 6 -o cat --no-pager >&2
  lim 20 systemctl stop "$auto" "$unit"
  back
  [ $made = 1 ] && rmdir "$t" 2>/dev/null
  exit 32
fi"#
            .to_string(),
        ),
        Change::PutBack => (String::new(), "on || exit 39".to_string()),
        Change::Remove => (
            r#"if mounted "$t"; then
  say "Asking its NAS"
  gone "$t" && exit 46
  # (first the share: stopping the automount would take it away also from a program that uses it)
  say "Unmounting it"
  lim 30 umount "$t"; r=$?
  if mounted "$t"; then [ $r = 124 ] && exit 46; users; exit 35; fi
fi
say "Turning off its automatic mount"
halt"#
                .to_string(),
            format!("reload\n{EMPTY}"),
        ),
        Change::ForceRemove => (
            r#"say "Taking the folder off"
detach "$t" -f
say "Turning off its automatic mount"
halt
# (a program can have asked for it again meanwhile)
detach "$t" -f"#
                .to_string(),
            r#"reload
if mounted "$t"; then exit 47; fi
covered "$t" && lim 10 umount -i -c -l "$t"
lim 5 systemctl stop --no-block "$unit"
if covered "$t"; then echo left=busy
elif tidy "$t"; [ -d "$t" ] && [ -n "$(ls -A "$t")" ]; then echo left=files; own
else mkdir -p "$t"; shut "$t"; fi"#
                .to_string(),
        ),
        // (the file is new when the old share goes, so the way back is the same for all that fails)
        Change::Replace => (
            r#"had=0; mounted "$t" && had=1
lim 5 systemctl is-active -q "$auto" && had=1
say "Asking its NAS"
gone "$t" && exit 46"#
                .to_string(),
            r#"# (the same share for reading or changing: programs can go on using it)
src=$(printf %s SOURCE | base64 -d); how=MODE
if same "$src" ""; then
  say "Switching it over"
  same "$src" $how || lim 30 mount -i -o remount,$how "$src" "$t"
  same "$src" $how || lim 30 mount -t nfs -o remount,$how "$src" "$t"
  if same "$src" $how; then reload; exit 0; fi
fi
say "Unmounting the old one"
if mounted "$t"; then lim 30 umount "$t"; r=$?; fi
if mounted "$t"; then cp -p /etc/fstab.before-crawlspace /etc/fstab; [ $r = 124 ] && exit 46; users; exit 35; fi
halt; tidy "$t"; own
if ! on; then
  journalctl -q -u "$unit" -n 6 -o cat --no-pager >&2
  lim 20 systemctl stop "$auto" "$unit"
  back
  if [ $had = 1 ]; then lim 45 systemctl start "$auto" || lim 40 mount "$t" || exit 37; fi
  exit 36
fi"#
            .replace("SOURCE", &packed(&source_at(new, target)))
            .replace("MODE", if is_read_only(new, target) { "ro" } else { "rw" }),
        ),
        Change::ForceReplace => (
            format!(
                r#"say "Trying the new one"
command -v mount.nfs >/dev/null || exit 33
d=$(mktemp -d) || exit 1
src=$(printf %s {} | base64 -d)
lim 45 mount -t nfs -o ro,soft,timeo=50,retrans=2 "$src" "$d" && lim 20 ls "$d"; r=$?
lim 10 umount -i -c -l "$d"; rmdir "$d" 2>/dev/null
[ $r = 0 ] || exit 48"#,
                packed(&source_at(new, target)),
            ),
            r#"say "Taking the old one off"
detach "$t" -f; halt; detach "$t" -f
if mounted "$t"; then cp -p /etc/fstab.before-crawlspace /etc/fstab; exit 47; fi
tidy "$t"; own
if ! on; then
  journalctl -q -u "$unit" -n 6 -o cat --no-pager >&2
  lim 20 systemctl stop "$auto" "$unit"
  back; shut "$t"
  exit 49
fi"#
            .to_string(),
        ),
    };
    format!(
        r#"{{
old=$(mktemp); echo {old} | base64 -d > "$old"
cmp -s "$old" /etc/fstab; same=$?; rm -f "$old"
[ $same = 0 ] || exit 30
t={target}; t=${{t%/}}
auto=$(systemd-escape -p --suffix=automount "$t"); unit=$(systemd-escape -p --suffix=mount "$t")
{MOUNTED}
{CAREFUL}
trap 'rm -f "$log"' EXIT
{nfs}
{before}
new=$(mktemp /etc/fstab.XXXXXX) || exit 1
echo {new} | base64 -d > "$new"; chown --reference=/etc/fstab "$new"; chmod --reference=/etc/fstab "$new"
{check}
cp -p /etc/fstab /etc/fstab.before-crawlspace && mv -f "$new" /etc/fstab || exit 1
{after}
exit 0
}} </dev/null
"#,
        old = packed(old),
        new = packed(new),
        target = quoted(&unescaped(target)),
    )
}

/// What a file mounts at a folder, such as nas:/mnt/tank/my videos.
fn source_at(fstab: &str, target: &str) -> String {
    fstab.lines().flat_map(mounts).find(|m| m.target == target).map(|m| unescaped(&m.source)).unwrap_or_default()
}

fn is_read_only(fstab: &str, target: &str) -> bool {
    fstab.lines().flat_map(mounts).any(|m| m.target == target && m.read_only)
}

/// After a restart. What is not mounted by then, and would not be when it is
/// used, is a folder on the disk of the server: nothing gets in there.
pub fn after_restart_script() -> String {
    format!(
        r#"{{
{MOUNTED}
{CAREFUL}
trap 'rm -f "$log"' EXIT
findmnt --fstab -rn -t nfs,nfs4,cifs -o TARGET | while read -r t; do shut "$(printf '%b' "$t")"; done
echo end=1
}} </dev/null
"#
    )
}

/// Looks at a share beside the one that is mounted at `target`, without changing anything.
pub fn compare_script(target: &str, s: &Share) -> String {
    format!(
        r#"{{ export LC_ALL=C; t={}; src={}
{MOUNTED}
command -v mount.nfs >/dev/null || exit 33
d=$(mktemp -d) || exit 1; a=$(mktemp); b=$(mktemp)
trap 'umount -l "$d" 2>/dev/null; rmdir "$d"; rm -f "$a" "$b"' EXIT
timeout -k 2 40 mount -t nfs -o ro,soft,timeo=50,retrans=2 "$src" "$d" >&2 || exit 32
timeout -k 1 30 ls -A "$d" >"$b" || exit 38
if timeout -k 1 20 stat -t "$t/." >/dev/null 2>&1 && mounted "$t" && timeout -k 1 30 ls -A "$t" >"$a"; then
  echo "old=$(wc -l <"$a")"
  sort -o "$a" "$a"; sort -o "$b" "$b"
  comm -23 "$a" "$b" | while IFS= read -r n; do echo "miss=$n"; done
  for l in /proc/[0-9]*/cwd /proc/[0-9]*/fd/*; do
    case "$(readlink "$l" 2>/dev/null)" in "$t"|"$t"/*) p=${{l#/proc/}}; cat "/proc/${{p%%/*}}/comm" ;; esac
  done 2>/dev/null | sort -u | head -n 5 | while IFS= read -r n; do echo "busy=$n"; done
fi
echo "new=$(wc -l <"$b")"
echo end=1
}} </dev/null
"#,
        quoted(&unescaped(target)),
        quoted(&s.source()),
    )
}

/// What the comparison found, in words. The second: whether it is something to look at first.
pub fn compared(text: &str) -> Option<(String, bool)> {
    let all = |k: &str| text.lines().filter_map(|l| l.split_once('=')).filter(|l| l.0 == k).map(|l| l.1.trim().to_string()).collect::<Vec<_>>();
    all("end").first()?;
    let new: u32 = all("new").first()?.parse().ok()?;
    let old: Option<u32> = all("old").first().and_then(|n| n.parse().ok());
    let missing = all("miss");
    let (mut say, mut bad) = match old {
        _ if new == 0 => ("The new share is empty. Copy the files there first.".to_string(), true),
        None => ("The share that is there now does not answer, so they can't be compared.".into(), true),
        Some(_) if missing.is_empty() => ("Everything at the top of the old share is in the new one, too. What is inside its folders was not compared.".into(), false),
        Some(old) => {
            let some = missing.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
            let more = if missing.len() > 5 { format!(" and {} more", missing.len() - 5) } else { String::new() };
            (format!("{} of the {old} files and folders at the top are missing in the new share: {some}{more}.", missing.len()), true)
        }
    };
    let busy = all("busy");
    if !busy.is_empty() {
        say += &format!(" Stop {} on the server first, because it uses this folder now.", busy.join(", "));
        bad = true;
    }
    Some((say, bad))
}

/// Mounts a share that is in the file.
pub fn mount_script(target: &str) -> String {
    format!(
        r#"{{ t={}; t=${{t%/}}
auto=$(systemd-escape -p --suffix=automount "$t")
{MOUNTED}
{CAREFUL}
trap 'rm -f "$log"' EXIT
{NFS}
mounted "$t" && exit 0
on || exit 32
}} </dev/null
"#,
        quoted(&unescaped(target))
    )
}

/// The same with the programs that the script named.
pub fn why_with(code: Option<i32>, said: &str) -> String {
    let all: Vec<&str> = said.lines().filter_map(|l| l.strip_prefix("busy=")).collect();
    let more = match all.iter().any(|p| p.starts_with("the terminal of ")) {
        _ if code != Some(35) || all.is_empty() => String::new(),
        true => format!(" It is in use by {}. Leave the folder there with cd, or close that SSH window.", all.join(", ")),
        false => format!(" It is in use by {}.", all.join(", ")),
    };
    format!("{}{more}", why(code))
}

/// What the exit codes of the scripts above mean.
pub fn why(code: Option<i32>) -> &'static str {
    match code {
        Some(255) | None => "The server does not answer over SSH. Check that it is on, and that this PC may sign in to it: Machines shows whether its key is there.",
        Some(UPDATE_RUNS) => "An update is running on this server already.",
        Some(crate::core::create::WRONG_MACHINE) => "Another server answers at this DNS name, so nothing was done there. Correct the name on the tab Manage of the machine.",
        Some(41) => "Ubuntu's own program for this is not on the server. Install ubuntu-release-upgrader-core and try again.",
        Some(30) => "The file /etc/fstab changed in the meantime. Press Check Now and try again.",
        Some(31) => "The new /etc/fstab has a mistake, so nothing was changed.",
        Some(32) => "The NAS did not give this share. Check the path, and that the NAS allows this server. Nothing else was changed.",
        Some(33) => "Ubuntu could not install nfs-common, which mounts NFS shares. The logs under Settings > Crawlspace say why.",
        Some(34) => "This folder has files in it already, and the share would hide them. Pick another name.",
        Some(35) => "Something on the server still uses this share, so it stays. Stop that first, or use force on the page of the mounted share.",
        Some(36) => "The NAS did not give the new share, so the old one is back. Check that the NAS allows this server.",
        Some(37) => "The NAS did not give the new share. The old line is back in fstab, but that share could not be mounted again either.",
        Some(39) => "Its line is back in fstab, but the share could not be mounted. Press Mount on its tab Mounted Shares.",
        Some(45) => "Ubuntu does not know this time zone. Correct it under Settings > New Machines. It looks like America/New_York, with the same capitals.",
        Some(42) => "It has nothing for this release of Ubuntu yet, so it stays off.",
        Some(43) => "The list of sources changed in the meantime. Press Check Now and try again.",
        Some(44) => "Its key does not fit any more, so it stays off. The website of the program says how to add the source again.",
        Some(50) => "It started, but ended again. Its line under Apps shows what it wrote last.",
        Some(51) => "It is not on the server any more.",
        Some(52) => "The server could not do that. The logs under Settings > Crawlspace say why.",
        Some(53) => "The new version could not be downloaded, so nothing was changed.",
        Some(54) => "The new version did not run, so the old one is back.",
        Some(55) => "Other containers use its network, and they would lose it. Update it where you set it up.",
        Some(56) => "The new version did not run, and the old one did not start again either. Its log below says why.",
        Some(57) => "Ubuntu could not install it. The logs under Settings > Crawlspace say why.",
        Some(58) => "The disk of the machine is larger, but the server could not use the new room. The logs under Settings > Crawlspace say why.",
        Some(46) => "The NAS or the share does not answer, so it can't be taken off cleanly. Nothing was changed. Open the share to remove or replace it by force.",
        Some(48) => "This server can't open the new share, so the old one was left alone. Check that the NAS allows this server.",
        Some(49) => "The old share is off, but the new one could not be mounted. The old line is back in fstab, and nothing can be saved in the folder meanwhile. Try the replacement again.",
        Some(47) => "The server does not let go of the share, because something there still waits for it. A restart of the machine ends that: press Force Restart.",
        Some(38) => "This server may not look into the new share.",
        _ => "It did not work. The logs under Settings > Crawlspace say why.",
    }
}

/// The shares of a server in a line, with a state and a word for it.
pub fn shares_summary(all: &[Mount]) -> (String, i32, String) {
    if all.is_empty() {
        return ("None yet".into(), 3, String::new());
    }
    let text = |t: &str| t.replace(r"\040", " ");
    let mut names: Vec<String> = all.iter().map(|m| text(m.target.trim_end_matches('/').rsplit('/').next().unwrap_or_default())).collect();
    let more = names.len().saturating_sub(3);
    names.truncate(3);
    let list = match (names.split_last(), more) {
        (Some((last, rest)), 0) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        (_, 0) => names.concat(),
        _ => format!("{} and {more} more", names.join(", ")),
    };
    let mut from: Vec<&str> = all.iter().filter_map(|m| m.source.trim_start_matches('/').split([':', '/']).next()).map(|s| if s.parse::<std::net::Ipv4Addr>().is_ok() { s } else { s.split('.').next().unwrap_or(s) }).collect();
    from.sort_unstable();
    from.dedup();
    let about = format!("{list}, from {}", from.join(" and "));
    match all.iter().filter(|m| m.state != MountState::Mounted).count() {
        0 => (about, 0, "All mounted".into()),
        n => (about, 2, format!("{n} not mounted")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FSTAB: &str = "# /etc/fstab\nUUID=1 / ext4 defaults 0 1\n/swap.img\tnone\tswap\tsw\t0\t0\n192.168.1.9:/volume1/video /mnt/old-nas nfs ro,soft 0 0";

    fn share() -> Share {
        Share { server: "nas.home.arpa".into(), path: "/mnt/tank/my videos/".into(), name: "videos".into(), read_only: false }
    }

    #[test]
    fn a_folder_for_a_share() {
        assert_eq!(folder_for("videos", |_| false), "videos");
        assert_eq!(folder_for("Home Videos", |n| n == "Home-Videos"), "Home-Videos-2");
        assert_eq!(folder_for(".é", |_| false), "share");
    }

    #[test]
    fn only_the_line_of_a_share_changes() {
        let one = add(FSTAB, &share()).unwrap();
        assert!(one.starts_with(FSTAB));
        assert!(one.ends_with("0 0\n# Crawlspace: videos\nnas.home.arpa:/mnt/tank/my\\040videos  /mnt/videos  nfs  defaults,_netdev,nofail,x-systemd.automount  0  0\n"), "{one}");
        assert_eq!(mounts(&one).iter().map(|m| (m.target.as_str(), m.ours, m.read_only)).collect::<Vec<_>>(), [("/mnt/old-nas", false, true), ("/mnt/videos", true, false)]);
        assert!(add(&one, &share()).unwrap_err().contains("already"));
        assert_eq!(remove(&one, "/mnt/videos").unwrap(), format!("{FSTAB}\n"));
        // not a share, not there
        for t in ["/", "/mnt/x"] {
            assert_eq!(remove(&one, t), None);
        }
        // one that somebody else wrote: only that line goes
        assert_eq!(remove(&one, "/mnt/old-nas").unwrap(), one.replace("192.168.1.9:/volume1/video /mnt/old-nas nfs ro,soft 0 0\n", ""));
    }

    #[test]
    fn a_share_can_not_carry_a_command() {
        assert_eq!(share().problem(), None);
        for bad in [Share { server: "a b".into(), ..share() }, Share { path: "/mnt/$(x)".into(), ..share() }, Share { path: "/mnt/../etc".into(), ..share() }, Share { path: "mnt".into(), ..share() }, Share { name: "a/b".into(), ..share() }, Share { name: "..".into(), ..share() }, Share { name: "a'b".into(), ..share() }] {
            assert!(bad.problem().is_some(), "{bad:?}");
        }
    }

    #[test]
    fn reads_the_answer() {
        let text = format!("system=Ubuntu 24.04.3 LTS\nid=ubuntu\nupdates=23\nsecurity=4\nnfs=1\nvm=1\nzone=Etc/UTC\nmissing=htop\nunused=32212254720\nrestart=1\nfstab={}\nmount=dead /mnt/old-nas\nend=1\n", packed(FSTAB));
        let r = read_report(&text).unwrap();
        assert_eq!(r.about(), ("23 Updates".into(), "4 of them for security. A restart finishes the last update. 1 share is not mounted".into()));
        let one = Report { updates: Some(1), security: 1, ..Default::default() };
        assert_eq!(one.about(), ("1 Update".into(), "It is for security".into()));
        assert_eq!(Report { updates: Some(0), ..Default::default() }.about(), ("Up to Date".into(), String::new()));
        assert_eq!(summary(&[&r, &one]), ("24 Updates on 2 Servers".into(), "5 of them for security. 1 server needs a restart to finish the last ones".into()));
        assert_eq!(summary(&[&one]), ("1 Update on 1 Server".into(), "It is for security".into()));
        assert_eq!(summary(&[&Report { updates: Some(0), ..Default::default() }]), ("No Updates".into(), String::new()));
        assert_eq!(r.mounts[0].state, MountState::NoAnswer);
        let s = Setup { time_zone: "Europe/Amsterdam".into(), packages: "htop".into(), security_updates: true };
        assert_eq!(
            r.differences(&s),
            [Difference::GuestAgent, Difference::SecurityUpdates, Difference::TimeZone("Etc/UTC".into()), Difference::Packages(vec!["htop".into()]), Difference::DiskSpace(30 << 30)]
        );
        assert_eq!(read_report(text.strip_suffix("end=1\n").unwrap()), None);
    }

    #[test]
    fn says_before_an_upgrade_that_there_is_little_room() {
        let drive = |name: &str, free: u64| Space { name: name.into(), used: 10 << 30, total: (10 << 30) + free };
        let r = |drives, unused| Report { drives, unused, ..Default::default() }.about_next(Some(true));
        assert!(r(vec![drive("/", 9 << 30), drive("/boot", 900 << 20)], 0).starts_with("First a snapshot"));
        assert_eq!(r(vec![drive("/", 2 << 30)], 30 << 30).split(" First a").next().unwrap(), "Only 2 GB are free at /, and an upgrade often needs 5 GB. Apply Unused Disk Space below first.");
        assert_eq!(r(vec![drive("/", 9 << 30), drive("/boot", 100 << 20)], 30 << 30).split(" First a").next().unwrap(), "Only 100 MB are free at /boot, and an upgrade often needs 400 MB. Make room first.");
    }

    #[test]
    fn says_why_an_upgrade_stopped() {
        let why = |t: &str| read_upgrade(&format!("release=24.04\nstate=1\n{t}end=1\n")).unwrap().reason();
        assert_eq!(why("error=2026-12-31 10:00:00,1 ERROR Not enough free disk space The upgrade needs 300 M on disk '/boot'. (None)\nsaid=x\n"), "Ubuntu says: Not enough free disk space The upgrade needs 300 M on disk '/boot'.");
        assert!(why("said=Please install all available updates\nwaiting=docker-ce nginx\n").starts_with("These packages have an update that Ubuntu did not install: docker-ce, nginx."));
        assert_eq!(why("said=No new release found.\n"), "Ubuntu says: No new release found.");
        assert!(why("").starts_with("Logs in"));
    }

    #[test]
    fn an_old_time_zone_gets_its_name_of_today() {
        let s = Setup { time_zone: "America/Indianapolis".into(), packages: String::new(), security_updates: false };
        let at = |zone: &str| Report { ubuntu: true, nfs: true, zone: zone.into(), ..Default::default() }.differences(&s);
        assert_eq!(at("Etc/UTC"), [Difference::TimeZone("Etc/UTC".into())]);
        assert!(at("Etc/UTC")[0].script(&s).contains("timedatectl set-timezone 'America/Indiana/Indianapolis'"));
        assert_eq!(at("Etc/UTC")[0].change(&s), "Changes it from Etc/UTC to America/Indiana/Indianapolis");
        // done, under either name
        assert_eq!((at("America/Indiana/Indianapolis"), at("America/Indianapolis")), (vec![], vec![]));
        assert_eq!(zone_now("Europe/Amsterdam"), "Europe/Amsterdam");
    }

    #[test]
    fn nfs_support_comes_with_the_first_share() {
        let script = |c| fstab_script("a\n", "b\n", c, "/mnt/videos");
        assert!(script(Change::Add).contains("install nfs-common") && mount_script("/mnt/videos").contains("install nfs-common"));
        assert!(!script(Change::Remove).contains("nfs-common"));
        #[cfg(unix)]
        for s in [script(Change::Add), script(Change::Remove), script(Change::ForceRemove), after_restart_script(), script(Change::ForceReplace), script(Change::Replace), script(Change::PutBack), mount_script("/mnt/videos"), compare_script("/mnt/videos", &share()), watch_script(), check_script("htop")] {
            assert!(s.contains("mounted() {") && !s.contains("--mountpoint"));
            assert!(std::process::Command::new("bash").args(["-n", "-c", &s]).status().unwrap().success());
        }
    }

    /// Runs a script beside made-up programs that behave like a server whose NAS is gone: asking
    /// systemd to read fstab again hangs there, and so does a clean umount. `dead` and `well` are
    /// what is mounted. Gives back the code, what it said, what it ran, and fstab and the mounts.
    #[cfg(target_os = "linux")]
    fn play(name: &str, change: Change, dead: &[&str], well: &[&str], to: Option<&str>) -> (i32, String, String, String, String) {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("crawlspace-play-{}-{name}", std::process::id()));
        std::fs::create_dir_all(d.join("bin")).unwrap();
        let at = |n: &str| d.join(n).to_str().unwrap().to_string();
        let (mut fstab, mut info) = (String::from("UUID=1 / ext4 defaults 0 1\n"), String::new());
        for (n, gone) in dead.iter().map(|n| (n, true)).chain(well.iter().map(|n| (n, false))) {
            std::fs::create_dir_all(at(n)).unwrap();
            fstab += &format!("old:/x/{n} {} nfs defaults 0 0\n", at(n));
            // (nothing listens there)
            let how = if name == "same" { "ro" } else { "rw" };
            info += &format!("1 1 0:1 / {} {how} - nfs4 old:/x/{n} {how},hard{}\n", at(n), if gone { ",addr=127.0.0.1" } else { "" });
        }
        if name.starts_with("own") {
            std::fs::create_dir_all(at("one/empty/deeper")).unwrap();
            std::fs::create_dir_all(at("one/made/empty")).unwrap();
            std::fs::write(at("one/made/file"), "x").unwrap();
        } else if name.starts_with("made") {
            std::fs::create_dir_all(at("one/empty/deeper")).unwrap();
        }
        let program = |n: &str, text: &str| {
            let text = format!("#!/bin/bash\necho \"{n} $*\" >>{log}\nI={info}\n{text}\n", log = at("log"), info = at("info"));
            std::fs::write(at("bin/") + n, text).unwrap();
            std::fs::set_permissions(at("bin/") + n, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        program("systemctl", "case \"$*\" in daemon-reload) ! grep -q addr= $I || exec sleep 300 ;; start*) echo \"1 1 0:2 / $(cat $I.t) rw - nfs4 new:/y rw\" >>$I ;; esac");
        program("umount", "case \"$*\" in *-l*) ;; *) ! grep -q \" ${!#} .*addr=\" $I || exec sleep 300 ;; esac; grep -v \" ${!#} \" $I >$I.n; cat $I.n >$I");
        program("mount", "case \"$*\" in *remount*) sed -i \"s/ ro - \\(.*\\) ro,/ rw - \\1 rw,/\" $I ;; *refused*) echo no >&2; exit 32 ;; -t*) ;; *) echo \"1 1 0:2 / ${!#} rw - nfs4 new:/y rw\" >>$I ;; esac");
        for n in ["chattr", "journalctl", "mount.nfs", "findmnt"] {
            program(n, "");
        }
        program("systemd-escape", "echo a.unit");
        std::fs::write(at("info"), info).unwrap();
        std::fs::write(at("info.t"), at("one")).unwrap();
        std::fs::write(at("fstab"), &fstab).unwrap();
        let one = at("one");
        let new = match to {
            Some(path) => replace(&fstab, &one, &Share { server: if name == "same" { "old" } else { "new" }.into(), path: path.into(), name: "x".into(), read_only: false }).unwrap(),
            None => remove(&fstab, &one).unwrap(),
        };
        let script = fstab_script(&fstab, &new, change, &one).replace("/etc/fstab", &at("fstab")).replace("/proc/self/mountinfo", &at("info"));
        let out = std::process::Command::new("bash").args(["-c", &script]).env("PATH", format!("{}:{}", at("bin"), std::env::var("PATH").unwrap())).output().unwrap();
        let read = |n: &str| std::fs::read_to_string(at(n)).unwrap_or_default().replace(d.to_str().unwrap(), "");
        let all = (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).replace(d.to_str().unwrap(), ""), read("log"), read("fstab"), read("info"));
        std::fs::remove_dir_all(d).unwrap();
        all
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_share_that_is_gone_comes_off_only_by_force() {
        let start = std::time::Instant::now();
        // cleanly: it says so, and changes nothing
        let (code, _, ran, fstab, info) = play("clean", Change::Remove, &["one"], &[], None);
        assert_eq!((code, ran.contains("umount"), fstab.contains("/one "), info.contains("/one ")), (46, false, true, true), "{ran}");
        let (code, _, ran, fstab, _) = play("clean-replace", Change::Replace, &["one"], &[], Some("/y"));
        assert_eq!((code, ran.contains("umount"), fstab.contains("old:/x/one ")), (46, false, true));
        // by force: also while another one is gone, which systemd would wait for
        let (code, said, ran, fstab, info) = play("force", Change::ForceRemove, &["one", "two"], &[], None);
        assert_eq!((code, fstab.contains("/one "), fstab.contains("/two "), info.contains("/one "), info.contains("/two ")), (0, false, true, false, true), "{ran}");
        assert!(said.contains("step=Taking the folder off\n") && !ran.contains("daemon-reload") && ran.contains("chattr +i /one"), "{said}{ran}");
        let (code, _, ran, ..) = play("force-one", Change::ForceRemove, &["one"], &["three"], None);
        assert!(code == 0 && ran.contains("daemon-reload"), "{ran}");
        assert!(start.elapsed().as_secs() < 60);
    }

    #[test]
    fn says_who_uses_a_share() {
        assert_eq!(why_with(Some(35), "step=x\n"), why(Some(35)));
        assert!(why_with(Some(35), "busy=jellyfin\n").ends_with(" It is in use by jellyfin."));
        assert!(why_with(Some(35), "busy=sonarr\nbusy=the terminal of alex\n").contains("in use by sonarr, the terminal of alex. Leave the folder"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn finds_who_uses_a_share() {
        let d = std::env::temp_dir().join(format!("crawlspace-users-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut held = std::process::Command::new("sleep").arg("20").current_dir(&d).spawn().unwrap();
        let mut shell = std::process::Command::new("bash").args(["-c", "sleep 20; true"]).current_dir(&d).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let out = std::process::Command::new("bash").args(["-c", &format!("{CAREFUL}\nt={}; users; rm -f \"$log\"", d.to_str().unwrap())]).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        let (_, _) = (held.kill(), shell.kill());
        let (_, _) = (held.wait(), shell.wait());
        std::fs::remove_dir_all(d).unwrap();
        assert!(said.contains("busy=sleep\n") && said.contains("busy=the terminal of "), "{said}");
    }

    /// An app can have saved in the folder on the server's own disk while there was no share.
    #[test]
    #[cfg(target_os = "linux")]
    fn files_under_a_share_stay_and_are_told() {
        for (name, change, dead) in [("own-force", Change::ForceRemove, true), ("own-clean", Change::Remove, false)] {
            let (gone, well) = if dead { (&["one"][..], &[][..]) } else { (&[][..], &["one"][..]) };
            let (code, said, ran, ..) = play(name, change, gone, well, None);
            assert_eq!((code, said.contains("own=made\n"), said.contains("own=empty"), ran.contains("chattr +i")), (0, true, false, false), "{said}{ran}");
            assert!(left_over(&said, "/mnt/one").unwrap().contains("files of its own on this server: made."));
        }
        let (code, said, ..) = play("own-replace", Change::ForceReplace, &["one"], &[], Some("/y"));
        assert!(code == 0 && left_over(&said, "/mnt/one").unwrap().starts_with("The new share is there. Under it"), "{said}");
        // only empty folders: they are gone, and so nothing is told
        let (code, said, ran, ..) = play("made-force", Change::ForceRemove, &["one"], &[], None);
        assert_eq!((code, left_over(&said, "/mnt/one"), ran.contains("chattr +i /one")), (0, None, true), "{said}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_new_share_is_tried_before_the_old_one_goes() {
        let (code, _, ran, fstab, info) = play("refused", Change::ForceReplace, &["one"], &[], Some("/refused"));
        assert_eq!((code, fstab.contains("old:/x/one "), info.contains("old:/x/one ")), (48, true, true), "{ran}");
        for (name, dead) in [("alone", &["one"][..]), ("beside", &["one", "two"][..])] {
            let (code, _, ran, fstab, info) = play(name, Change::ForceReplace, dead, &[], Some("/y"));
            assert_eq!((code, fstab.contains("new:/y "), fstab.contains("old:/x/one "), info.contains("old:/x/one "), info.contains("/one rw - nfs4 new:/y")), (0, true, false, false, true), "{ran}");
        }
        // the same one, and now also to change files: whatever uses it can go on
        let (code, said, ran, fstab, info) = play("same", Change::Replace, &[], &["one"], Some("/x/one"));
        assert_eq!((code, ran.contains("umount"), said.contains("Switching"), info.contains("rw - nfs4 old:/x/one rw,"), fstab.contains("defaults,_netdev")), (0, false, true, true, true), "{said}{ran}{info}");
        // a share that answers comes off cleanly
        let (code, _, ran, _, info) = play("works", Change::Replace, &[], &["one"], Some("/y"));
        assert_eq!((code, ran.contains("-l"), info.contains("new:/y")), (0, false, true), "{ran}");
        let (code, _, ran, fstab, _) = play("works-off", Change::Remove, &[], &["one"], None);
        assert_eq!((code, ran.contains("-l"), fstab.contains("/one ")), (0, false, false), "{ran}");
    }

    /// (also with a space in the name, and without a look at the folder)
    #[test]
    #[cfg(target_os = "linux")]
    fn knows_what_is_mounted() {
        let is = |list: &str, t: &str| {
            let file = std::env::temp_dir().join(format!("crawlspace-mounts-{}-{}", std::process::id(), t.len()));
            std::fs::write(&file, list).unwrap();
            let script = format!("{}\nmounted '{t}'", MOUNTED.replace("/proc/self/mountinfo", file.to_str().unwrap()));
            let yes = std::process::Command::new("bash").args(["-c", &script]).status().unwrap().success();
            std::fs::remove_file(file).unwrap();
            yes
        };
        let list = "58 29 0:48 / /mnt/my\\040films rw,relatime shared:5 - nfs4 nas:/x rw\n59 29 0:49 / /mnt/a rw - autofs systemd-1 rw\n60 59 0:50 / /mnt/b rw master:1 - tmpfs x rw\n";
        assert!(is(list, "/mnt/my films"));
        assert!(!is(list, "/mnt/a") && !is(list, "/mnt/b") && !is(list, "/mnt/my"));
    }

    #[test]
    fn points_a_folder_at_another_share() {
        let s = Share { server: "nas.lan".into(), path: "/mnt/tank/my films/".into(), name: "x".into(), read_only: true };
        let new = replace(FSTAB, "/mnt/old-nas", &s).unwrap();
        let line = r"nas.lan:/mnt/tank/my\040films  /mnt/old-nas  nfs  defaults,ro,_netdev,nofail,x-systemd.automount  0  0";
        assert_eq!(new, FSTAB.replace("192.168.1.9:/volume1/video /mnt/old-nas nfs ro,soft 0 0", &format!("{MARK} old-nas\n{line}\n")));
        // again: still one comment
        let again = replace(&new, "/mnt/old-nas", &Share { read_only: false, ..s.clone() }).unwrap();
        assert_eq!(again, new.replace("defaults,ro,", "defaults,"));
        assert!(mounts(&again)[0].ours && replace(FSTAB, "/", &s).is_none() && replace(FSTAB, "/mnt/none", &s).is_none());
        assert_eq!(compared("old=3\nmiss=a b\nmiss=c\nnew=1\nbusy=smbd\nend=1\n").unwrap(), ("2 of the 3 files and folders at the top are missing in the new share: a b, c. Stop smbd on the server first, because it uses this folder now.".into(), true));
        assert!(!compared("old=3\nnew=4\nend=1\n").unwrap().1);
        assert!(compared("new=0\nend=1").unwrap().0.contains("is empty") && compared("new=2\nend=1").unwrap().0.contains("does not answer"));
        assert_eq!(compared("old=3\nnew=4\n"), None);
    }

    #[test]
    fn a_share_comes_back_as_it_was() {
        let old = "a / ext4\n# Crawlspace: b\nnas:/b  /mnt/b  nfs  ro  0  0\nx:/y /mnt/y nfs defaults 0 0";
        for t in ["/mnt/b", "/mnt/y"] {
            let less = remove(old, t).unwrap();
            let again = put_back(&less, &lines_of(old, t));
            assert_eq!((mounts(&again).len(), lines_of(&again, t)), (2, lines_of(old, t)));
        }
        assert_eq!(lines_of(old, "/mnt/b"), "# Crawlspace: b\nnas:/b  /mnt/b  nfs  ro  0  0\n");
        assert_eq!(lines_of(old, "/mnt/z"), "");
        assert!(left_over("left=files\n", r"/mnt/my\040b").unwrap().contains("folder /mnt/my b stays, because it has files"));
        assert_eq!(left_over("", "/mnt/b"), None);
    }
}
