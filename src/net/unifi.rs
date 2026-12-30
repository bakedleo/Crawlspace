//! UniFi, only to look: which address a machine has, by its MAC address, and which name UniFi's
//! DNS page gives that address. This uses only the official API of UniFi Network, which knows
//! connected clients and, from version 10.1, the DNS records. The name set on a client itself is
//! not in it; the lookup in DNS finds that one.

use crate::core::ssh::valid_host;
use crate::net::tls::{pinned_config, PinState};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Facts {
    pub version: String,
    /// By MAC address in small letters, with colons.
    addresses: HashMap<String, IpAddr>,
    names: HashMap<IpAddr, Vec<String>>,
}

impl Facts {
    pub fn address(&self, macs: &[String]) -> Option<IpAddr> {
        macs.iter().find_map(|m| self.addresses.get(&m.to_lowercase())).copied()
    }

    /// The names of an address, the one that is like the machine's first.
    pub fn names(&self, ip: IpAddr, machine: &str) -> Vec<String> {
        let mut names = self.names.get(&ip).cloned().unwrap_or_default();
        names.sort_by_key(|n| (!n.split('.').next().unwrap_or_default().eq_ignore_ascii_case(machine), n.len(), n.clone()));
        names
    }
}

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
    #[serde(rename = "totalCount", default)]
    total: usize,
}

#[derive(Deserialize)]
struct Info {
    #[serde(rename = "applicationVersion")]
    version: String,
}

#[derive(Deserialize)]
struct Site {
    id: String,
}

#[derive(Deserialize)]
struct Connected {
    #[serde(rename = "macAddress")]
    mac: Option<String>,
    #[serde(rename = "ipAddress")]
    ip: Option<String>,
}

#[derive(Deserialize)]
struct Record {
    r#type: String,
    enabled: bool,
    domain: Option<String>,
    #[serde(rename = "ipv4Address")]
    ip: Option<String>,
}

pub struct Unifi {
    base: String,
    key: String,
    http: reqwest::Client,
    pins: Arc<Mutex<PinState>>,
}

impl Unifi {
    pub fn new(address: &str, key: &str, pins: Arc<Mutex<PinState>>) -> Unifi {
        Unifi::at(format!("https://{address}"), key, pins)
    }

    fn at(start: String, key: &str, pins: Arc<Mutex<PinState>>) -> Unifi {
        let http = reqwest::Client::builder()
            .use_preconfigured_tls((*pinned_config(pins.clone())).clone())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        Unifi { base: format!("{start}/proxy/network/integration/v1"), key: key.into(), http, pins }
    }

    /// None if this version of UniFi does not have it.
    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, String> {
        self.pins.lock().unwrap().changed = false;
        let answer = match self.http.get(format!("{}{path}", self.base)).header("X-API-KEY", &self.key).send().await {
            Ok(a) => a,
            Err(_) if self.pins.lock().unwrap().changed => return Err("UniFi's certificate has changed. If you expected that, remove the connection and add it again.".into()),
            Err(e) => {
                log::info!("UniFi: no answer: {:?}", e.without_url());
                return Err("UniFi does not answer. Check its address.".into());
            }
        };
        match answer.status().as_u16() {
            200..=299 => answer.json().await.map(Some).map_err(|e| {
                log::warn!("UniFi: answer not understood: {}", e.without_url());
                "UniFi sent an answer that Crawlspace does not understand.".into()
            }),
            401 | 403 => Err("UniFi does not take this API key.".into()),
            404 => Ok(None),
            n => Err(format!("UniFi answered with error {n}.")),
        }
    }

    async fn all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, String> {
        let mut out = vec![];
        loop {
            let Some(p) = self.get::<Page<T>>(&format!("{path}?offset={}&limit=200", out.len())).await? else { return Ok(out) };
            let more = !p.data.is_empty();
            out.extend(p.data);
            if !more || out.len() >= p.total {
                return Ok(out);
            }
        }
    }

    pub async fn read(&self) -> Result<Facts, String> {
        let info: Info = self.get("/info").await?.ok_or("There is no UniFi Network with an API at this address.")?;
        let mut f = Facts { version: info.version, ..Default::default() };
        for site in self.all::<Site>("/sites").await? {
            for c in self.all::<Connected>(&format!("/sites/{}/clients", site.id)).await? {
                if let (Some(mac), Some(Ok(ip))) = (c.mac, c.ip.map(|i| i.parse())) {
                    f.addresses.insert(mac.to_lowercase().replace('-', ":"), ip);
                }
            }
            for r in self.all::<Record>(&format!("/sites/{}/dns/policies", site.id)).await? {
                let (true, "A_RECORD", Some(name), Some(Ok(ip))) = (r.enabled, r.r#type.as_str(), r.domain, r.ip.map(|i| i.parse())) else { continue };
                if valid_host(&name) {
                    f.names.entry(ip).or_default().push(name.to_lowercase());
                }
            }
        }
        Ok(f)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::net::proxmox::tests::serve;

    pub fn facts() -> Facts {
        Facts {
            version: "10.6.106".into(),
            addresses: [("bc:24:11:00:00:01".to_string(), "10.0.0.7".parse().unwrap())].into(),
            names: [("10.0.0.1".parse().unwrap(), vec!["www.home.arpa".into(), "web.home.arpa".into()]), ("10.0.0.7".parse().unwrap(), vec!["nas.home.arpa".into()])].into(),
        }
    }

    #[tokio::test]
    async fn reads_clients_and_names() {
        let start = serve(|line, text| {
            assert!(text.to_lowercase().contains("x-api-key: secret"));
            assert!(line.starts_with("GET /proxy/network/integration/v1/"), "{line}");
            let one = |data: &str| (200, format!(r#"{{"offset":0,"limit":200,"count":1,"totalCount":2,"data":[{data}]}}"#));
            match line.trim_start_matches("GET /proxy/network/integration/v1") {
                "/info" => (200, r#"{"applicationVersion":"10.6.106"}"#.into()),
                "/sites?offset=0&limit=200" => (200, r#"{"totalCount":1,"data":[{"id":"s","name":"Default"}]}"#.into()),
                "/sites/s/clients?offset=0&limit=200" => one(r#"{"type":"WIRED","macAddress":"BC:24:11:00:00:01","ipAddress":"10.0.0.7"}"#),
                "/sites/s/clients?offset=1&limit=200" => one(r#"{"type":"VPN"}"#),
                "/sites/s/dns/policies?offset=0&limit=200" => (200, r#"{"totalCount":4,"data":[{"type":"A_RECORD","enabled":true,"domain":"NAS.home.arpa","ipv4Address":"10.0.0.7"},
                    {"type":"A_RECORD","enabled":false,"domain":"off.home.arpa","ipv4Address":"10.0.0.7"},{"type":"A_RECORD","enabled":true,"domain":"*.home.arpa","ipv4Address":"10.0.0.7"},
                    {"type":"CNAME_RECORD","enabled":true,"domain":"x.home.arpa","targetDomain":"y"}]}"#.into()),
                other => panic!("{other}"),
            }
        })
        .await;
        let f = Unifi::at(start, "secret", Arc::default()).read().await.unwrap();
        let ip = f.address(&["bc:24:11:00:00:01".into()]).unwrap();
        assert_eq!((ip.to_string(), f.names(ip, "x")), ("10.0.0.7".into(), vec!["nas.home.arpa".to_string()]));
        // the name like the machine's comes first
        assert_eq!(facts().names("10.0.0.1".parse().unwrap(), "www")[0], "www.home.arpa");
    }

    #[tokio::test]
    async fn an_older_unifi_has_no_names() {
        let start = serve(|line, _| match line.trim_start_matches("GET /proxy/network/integration/v1") {
            "/info" => (200, r#"{"applicationVersion":"9.4.19"}"#.into()),
            l if l.starts_with("/sites?") => (200, r#"{"totalCount":1,"data":[{"id":"s"}]}"#.into()),
            l if l.contains("clients") => (200, r#"{"totalCount":0,"data":[]}"#.into()),
            _ => (404, "{}".into()),
        })
        .await;
        assert_eq!(Unifi::at(start, "k", Arc::default()).read().await.unwrap().version, "9.4.19");
        let start = serve(|_, _| (401, "{}".into())).await;
        assert!(Unifi::at(start, "k", Arc::default()).read().await.unwrap_err().contains("API key"));
    }
}
