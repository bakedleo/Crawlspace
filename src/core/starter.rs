//! An app that a new Ubuntu server gets right away, in Docker.

use crate::core::create::{zone_now, Plan, RESTART, WRONG_MACHINE};

#[derive(Debug, PartialEq, Eq)]
pub struct Starter {
    pub name: &'static str,
    id: &'static str,
    image: &'static str,
    /// Where its web page is; 0 for Docker alone.
    pub port: u16,
    /// What it keeps, beside each other in its folder: the name there and in the container.
    keeps: &'static [(&'static str, &'static str)],
}

/// By name, and Docker alone first.
pub const STARTERS: [Starter; 8] = [
    Starter { name: "Docker Only", id: "", image: "", port: 0, keeps: &[] },
    Starter { name: "Jellyfin", id: "jellyfin", image: "jellyfin/jellyfin:latest", port: 8096, keeps: &[("config", "/config"), ("cache", "/cache")] },
    Starter { name: "Lidarr", id: "lidarr", image: "lscr.io/linuxserver/lidarr:latest", port: 8686, keeps: CONFIG },
    Starter { name: "Prowlarr", id: "prowlarr", image: "lscr.io/linuxserver/prowlarr:latest", port: 9696, keeps: CONFIG },
    Starter { name: "Radarr", id: "radarr", image: "lscr.io/linuxserver/radarr:latest", port: 7878, keeps: CONFIG },
    Starter { name: "SABnzbd", id: "sabnzbd", image: "lscr.io/linuxserver/sabnzbd:latest", port: 8080, keeps: CONFIG },
    Starter { name: "Sonarr", id: "sonarr", image: "lscr.io/linuxserver/sonarr:latest", port: 8989, keeps: CONFIG },
    Starter { name: "Uptime Kuma", id: "uptime-kuma", image: "louislam/uptime-kuma:2", port: 3001, keeps: &[("data", "/app/data")] },
];
const CONFIG: &[(&str, &str)] = &[("config", "/config")];

pub const NO_DOCKER: i32 = 92;
pub const NO_IMAGE: i32 = 93;
pub const NOT_STARTED: i32 = 94;
pub const NO_PAGE: i32 = 95;

impl Starter {
    pub fn title(&self) -> &'static str {
        if self.port == 0 { "Docker" } else { self.name }
    }

    pub fn web(&self, dns: &str) -> Option<String> {
        (self.port > 0).then(|| format!("http://{dns}:{}", self.port))
    }

    /// Its compose.yaml. It sees all shares of the server under the same names, also ones that are
    /// mounted later.
    fn compose(&self, zone: &str) -> String {
        let keeps: String = self.keeps.iter().map(|(here, there)| format!("      - ./{here}:{there}\n")).collect();
        let zone = if zone.is_empty() { "Etc/UTC" } else { zone_now(zone) };
        format!(
            r#"services:
  {id}:
    image: {image}
    container_name: {id}
    restart: unless-stopped
    environment:
      TZ: {zone}
      PUID: "1000"
      PGID: "1000"
    ports:
      - "{port}:{port}"
    volumes:
{keeps}      - /mnt:/mnt:rslave
"#,
            id = self.id,
            image = self.image,
            port = self.port,
        )
    }
}

/// Runs as root at the end of everything, and may run again after it failed.
pub fn script(p: &Plan, s: &Starter) -> String {
    let mut run = String::new();
    if s.port > 0 {
        // (SABnzbd answers only to names it knows)
        let known = if s.id == "sabnzbd" { format!("[ -e config/sabnzbd.ini ] || printf '[misc]\\nhost_whitelist = {},\\n' > config/sabnzbd.ini\n", p.dns) } else { String::new() };
        let folders = s.keeps.iter().map(|k| k.0).collect::<Vec<_>>().join(" ");
        run = format!(
            r#"mkdir -p /opt/{id} && cd /opt/{id} && mkdir -p {folders} || exit {NOT_STARTED}
[ -e compose.yaml ] || cat > compose.yaml <<'END'
{compose}END
{known}chown -R 1000:1000 {folders}
docker compose pull -q >&2 || exit {NO_IMAGE}
docker compose up -d >&2 || exit {NOT_STARTED}
for i in $(seq 60); do
  curl -s -o /dev/null --max-time 5 http://127.0.0.1:{port}/ && exit 0
  sleep 2
done
docker compose logs --tail 20 >&2
exit {NO_PAGE}
"#,
            id = s.id,
            port = s.port,
            compose = s.compose(&p.setup.time_zone),
        );
    }
    format!(
        r#"set -u
{{
grep -qixF {mac} /sys/class/net/*/address || exit {WRONG_MACHINE}
(
export DEBIAN_FRONTEND=noninteractive
apt-get -q -y -o DPkg::Lock::Timeout=900 install docker.io docker-compose-v2 curl >&2 && systemctl enable --now docker >&2 || exit {NO_DOCKER}
{run}exit 0
)
code=$?
{RESTART}exit $code
}}
"#,
        mac = p.mac.to_lowercase(),
    )
}

pub fn why(code: Option<i32>) -> &'static str {
    match code {
        Some(WRONG_MACHINE) => "Another machine answers at this name, so nothing was changed on it.",
        Some(NO_DOCKER) => "Ubuntu could not install Docker.",
        Some(NO_IMAGE) => "The server could not download it.",
        Some(NOT_STARTED) => "Docker could not start it.",
        Some(NO_PAGE) => "It is installed, but its web page did not answer within a few minutes. It may still be starting.",
        _ => "The server did not finish it. The logs under Settings > Crawlspace say why.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::create::{tests::plan, Step};

    #[test]
    fn an_app_comes_last() {
        let p = Plan { app: Some(&STARTERS[5]), ..plan() };
        assert_eq!(p.steps().last(), Some(&Step::App));
        assert!(!crate::core::create::setup_script(&p).contains("reboot-required"));
        let s = script(&p, &STARTERS[5]);
        assert!(s.contains("host_whitelist = photo-server.home.arpa,") && s.contains("TZ: Europe/Amsterdam") && s.contains("reboot-required"));
        assert!(!script(&p, &STARTERS[0]).contains("compose.yaml"));
        assert_eq!((STARTERS[0].web("a.lan"), STARTERS[1].web("a.lan").unwrap().as_str()), (None, "http://a.lan:8096"));
    }

    /// For trying them on a real Docker: cargo test --lib starter -- --nocapture writes them there.
    #[test]
    fn scripts_are_right_for_bash() {
        for s in &STARTERS {
            let text = script(&plan(), s);
            if let Ok(to) = std::env::var("CRAWLSPACE_SCRIPTS") {
                std::fs::write(format!("{to}/starter-{}.sh", s.id), &text).unwrap();
            }
            if cfg!(unix) {
                use std::io::Write;
                let mut c = std::process::Command::new("bash").arg("-n").stdin(std::process::Stdio::piped()).spawn().unwrap();
                c.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
                assert!(c.wait().unwrap().success(), "{}", s.name);
            }
        }
    }
}
