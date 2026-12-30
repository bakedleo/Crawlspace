//! UniFi: which addresses are reserved, and the reservation with the DNS name for a new machine.
//! Its official API has no reservations, so this uses the one of UniFi's own web page. Nobody
//! promises that it stays as it is. So every answer is checked, and nothing but new entries is
//! ever written: no entry is changed or deleted.

use crate::net::tls::{pinned_config, PinState};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Longer lists of clients are cut off by UniFi.
const LIST_ENDS: usize = 3000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// It is not there, or not as this knows it. The user can still do it by hand.
    Away(String),
    /// Something has the address or the name already.
    Taken(String),
}

impl Fault {
    pub fn text(&self) -> &str {
        match self {
            Fault::Away(t) | Fault::Taken(t) => t,
        }
    }
}

fn away(t: &str) -> Fault {
    Fault::Away(t.into())
}

/// An entry for a device, off or on.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct Entry {
    mac: String,
    name: Option<String>,
    hostname: Option<String>,
    use_fixedip: bool,
    fixed_ip: Option<String>,
    local_dns_record: Option<String>,
    local_dns_record_enabled: bool,
    /// Only of one that is connected.
    ip: Option<String>,
}

impl Entry {
    fn called(&self) -> &str {
        [&self.name, &self.hostname].into_iter().flatten().find(|n| !n.is_empty()).unwrap_or(&self.mac)
    }

    fn fixed(&self) -> Option<Ipv4Addr> {
        self.fixed_ip.as_ref().filter(|_| self.use_fixedip)?.parse().ok()
    }

    fn dns(&self) -> Option<&str> {
        self.local_dns_record.as_deref().filter(|d| self.local_dns_record_enabled && !d.is_empty())
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct Network {
    #[serde(rename = "_id")]
    id: String,
    /// The gateway's address in it and its size, such as 10.0.0.1/24.
    ip_subnet: Option<String>,
}

impl Network {
    fn holds(&self, ip: Ipv4Addr) -> bool {
        let Some((gateway, bits)) = self.ip_subnet.as_ref().and_then(|s| s.split_once('/')) else { return false };
        let (Ok(gateway), Ok(bits @ 8..=30)) = (gateway.parse::<Ipv4Addr>(), bits.parse::<u32>()) else { return false };
        let mask = u32::MAX << (32 - bits);
        let (g, i) = (u32::from(gateway), u32::from(ip));
        g & mask == i & mask && g != i && i & !mask != 0 && i | mask != u32::MAX
    }
}

/// One line of UniFi's page of DNS records.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct Record {
    key: String,
    value: String,
}

#[derive(Deserialize)]
struct Site {
    name: String,
}

#[derive(Default)]
struct All {
    site: String,
    entries: Vec<Entry>,
    connected: Vec<Entry>,
    networks: Vec<Network>,
    records: Vec<Record>,
}

/// A new machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reservation {
    pub name: String,
    pub mac: String,
    pub ip: Ipv4Addr,
    pub dns: String,
}

struct Session {
    cookies: Vec<(String, String)>,
    csrf: String,
}

pub struct Unifi {
    start: String,
    user: String,
    password: String,
    http: reqwest::Client,
    pins: Arc<Mutex<PinState>>,
    session: tokio::sync::Mutex<Option<Session>>,
}

impl Unifi {
    pub fn new(address: &str, user: &str, password: &str, pins: Arc<Mutex<PinState>>) -> Unifi {
        Unifi::at(format!("https://{address}"), user, password, pins)
    }

    fn at(start: String, user: &str, password: &str, pins: Arc<Mutex<PinState>>) -> Unifi {
        let http = reqwest::Client::builder()
            .use_preconfigured_tls((*pinned_config(pins.clone())).clone())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        Unifi { start, user: user.into(), password: password.into(), http, pins, session: tokio::sync::Mutex::new(None) }
    }

    async fn send(&self, r: reqwest::RequestBuilder) -> Result<reqwest::Response, Fault> {
        self.pins.lock().unwrap().changed = false;
        r.send().await.map_err(|e| {
            if self.pins.lock().unwrap().changed {
                return away("UniFi's certificate has changed. If you expected that, remove the connection and add it again.");
            }
            log::info!("UniFi: no answer: {:?}", e.without_url());
            away("UniFi does not answer.")
        })
    }

    async fn sign_in(&self) -> Result<Session, Fault> {
        let form = json!({ "username": self.user, "password": self.password });
        let answer = self.send(self.http.post(format!("{}/api/auth/login", self.start)).json(&form)).await?;
        match answer.status().as_u16() {
            200..=299 => {}
            401 | 403 => return Err(away("UniFi does not take this user name and password.")),
            429 => return Err(away("UniFi refuses more sign-ins for now. Try again in a few minutes.")),
            499 => return Err(away("UniFi asks for a second factor. Use a local user, which has none.")),
            404 => return Err(away("There is no UniFi gateway at this name.")),
            n => return Err(Fault::Away(format!("UniFi answered the sign-in with error {n}."))),
        }
        let mut s = Session { cookies: vec![], csrf: String::new() };
        s.take(&answer);
        if s.cookies.is_empty() {
            return Err(away("UniFi signs in in a way that Crawlspace does not know."));
        }
        Ok(s)
    }

    /// Asks UniFi Network. Signs in first, and once more when the session has ended.
    async fn ask(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, Value), Fault> {
        let mut held = self.session.lock().await;
        let mut fresh = held.is_none();
        loop {
            if held.is_none() {
                *held = Some(self.sign_in().await?);
            }
            let s = held.as_mut().unwrap();
            let cookies = s.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
            let mut r = self.http.request(method.clone(), format!("{}/proxy/network{path}", self.start)).header("Cookie", cookies).header("X-CSRF-Token", s.csrf.as_str());
            if let Some(b) = body {
                r = r.json(b);
            }
            let answer = self.send(r).await?;
            let code = answer.status().as_u16();
            if code == 401 && !fresh {
                *held = None;
                fresh = true;
                continue;
            }
            s.take(&answer);
            return Ok((code, answer.json().await.unwrap_or(Value::Null)));
        }
    }

    /// The rows of an answer. (The newer half of this API leaves out the wrapping.)
    async fn rows<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, Fault> {
        let (code, mut v) = self.ask(Method::GET, path, None).await?;
        match code {
            200..=299 => {}
            401 | 403 => return Err(away("The user in UniFi may not see this. Give it the role Site Admin for Network.")),
            n => return Err(Fault::Away(format!("UniFi answered with error {n}."))),
        }
        let rows = if v.is_array() { v } else { v["data"].take() };
        serde_json::from_value(rows).map_err(|e| {
            log::warn!("UniFi: {path}: {e}");
            away("UniFi sent an answer that Crawlspace does not understand.")
        })
    }

    async fn read_all(&self) -> Result<Vec<All>, Fault> {
        let mut all = vec![];
        for site in self.rows::<Site>("/api/self/sites").await?.into_iter().map(|s| s.name) {
            if !site.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                continue;
            }
            all.push(All {
                entries: self.rows(&format!("/api/s/{site}/rest/user")).await?,
                connected: self.rows(&format!("/api/s/{site}/stat/sta")).await?,
                networks: self.rows(&format!("/api/s/{site}/rest/networkconf")).await?,
                // (older versions have no such page)
                records: self.rows(&format!("/v2/api/site/{site}/static-dns")).await.unwrap_or_default(),
                site,
            });
        }
        if all.is_empty() {
            return Err(away("The user in UniFi sees no network there. Give it the role Site Admin for Network."));
        }
        Ok(all)
    }

    /// Every address that something has: reserved, in use now, or with a DNS record.
    pub async fn used(&self) -> Result<Vec<Ipv4Addr>, Fault> {
        let mut used = vec![];
        for a in self.read_all().await? {
            used.extend(a.entries.iter().filter_map(Entry::fixed));
            used.extend(a.connected.iter().filter_map(|c| c.ip.as_ref()?.parse::<Ipv4Addr>().ok()));
            used.extend(a.records.iter().filter_map(|r| r.value.parse::<Ipv4Addr>().ok()));
        }
        Ok(used)
    }

    /// Adds the entry for a new machine. One that is there already as it should be is fine.
    pub async fn reserve(&self, new: &Reservation) -> Result<(), Fault> {
        let all = self.read_all().await?;
        for a in &all {
            if let Some(e) = a.entries.iter().find(|e| e.mac.eq_ignore_ascii_case(&new.mac)) {
                if e.is(new) {
                    return Ok(());
                }
                return Err(Fault::Taken(format!("UniFi has another entry for {} already, called {}. It stays as it is.", new.mac, e.called())));
            }
            if let Some(e) = a.entries.iter().find(|e| e.fixed() == Some(new.ip)).or(a.connected.iter().find(|c| c.ip == Some(new.ip.to_string()))) {
                return Err(Fault::Taken(format!("{} belongs to {} in UniFi already. Start over with another address.", new.ip, e.called())));
            }
            let named = a.entries.iter().any(|e| e.dns().is_some_and(|d| d.eq_ignore_ascii_case(&new.dns)));
            if named || a.records.iter().any(|r| r.key.eq_ignore_ascii_case(&new.dns)) {
                return Err(Fault::Taken(format!("UniFi knows the DNS name {} already. Start over with another name.", new.dns)));
            }
            if a.records.iter().any(|r| r.value == new.ip.to_string()) {
                return Err(Fault::Taken(format!("{} has a DNS record in UniFi already. Start over with another address.", new.ip)));
            }
        }
        if all.iter().any(|a| a.entries.len() >= LIST_ENDS) {
            return Err(away("UniFi knows too many devices to show them all, so Crawlspace can't be sure that the address is free."));
        }
        let fits: Vec<(&All, &Network)> = all.iter().flat_map(|a| a.networks.iter().map(move |n| (a, n))).filter(|(_, n)| n.holds(new.ip)).collect();
        let [(a, network)] = fits[..] else {
            return Err(Fault::Taken(format!("{} is in none of the networks of UniFi. Start over with another address.", new.ip)));
        };
        let body = json!({
            "mac": new.mac.to_lowercase(),
            "name": new.name,
            "noted": true,
            "use_fixedip": true,
            "fixed_ip": new.ip,
            "network_id": network.id,
            "local_dns_record_enabled": true,
            "local_dns_record": new.dns,
        });
        let path = format!("/api/s/{}/rest/user", a.site);
        let (code, answer) = self.ask(Method::POST, &path, Some(&body)).await?;
        let why = answer["meta"]["msg"].as_str().unwrap_or_default();
        // (this one says yes with an error inside, too)
        if !(200..=299).contains(&code) || answer["meta"]["rc"] == "error" {
            log::warn!("UniFi: new entry: {code} {why}");
            return Err(match code {
                401 | 403 => away("The user in UniFi may not add devices. Give it the role Site Admin for Network."),
                _ => Fault::Away(format!("UniFi refused the new entry{}.", if why.is_empty() { String::new() } else { format!(" ({why})") })),
            });
        }
        // what counts is what it kept
        let kept = self.rows::<Entry>(&path).await?;
        if !kept.iter().any(|e| e.is(new)) {
            return Err(Fault::Away(format!("UniFi made an entry for {}, but not with this address and DNS name.", new.mac)));
        }
        log::info!("UniFi: added an entry for {}", new.name);
        Ok(())
    }
}

impl Entry {
    fn is(&self, r: &Reservation) -> bool {
        self.mac.eq_ignore_ascii_case(&r.mac) && self.fixed() == Some(r.ip) && self.dns().is_some_and(|d| d.eq_ignore_ascii_case(&r.dns))
    }
}

impl Session {
    /// Keeps what an answer says about the session. It is renewed now and then.
    fn take(&mut self, answer: &reqwest::Response) {
        use base64::Engine;
        let h = answer.headers();
        for c in h.get_all("set-cookie").iter().filter_map(|c| c.to_str().ok()) {
            let Some((k, v)) = c.split(';').next().and_then(|c| c.split_once('=')) else { continue };
            let (k, v) = (k.trim(), v.trim());
            self.cookies.retain(|(o, _)| o != k);
            if v.is_empty() {
                continue;
            }
            self.cookies.push((k.into(), v.into()));
            // some versions put the token for writing only inside of the cookie
            let inside = v.split('.').nth(1).and_then(|p| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p.trim_end_matches('=')).ok()).and_then(|p| serde_json::from_slice::<Value>(&p).ok());
            if let Some(t) = inside.as_ref().and_then(|v| v["csrfToken"].as_str()) {
                self.csrf = t.into();
            }
        }
        if let Some(t) = ["x-updated-csrf-token", "x-csrf-token"].iter().find_map(|n| h.get(*n)?.to_str().ok()) {
            self.csrf = t.into();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::net::proxmox::tests::serve_with;

    /// A made-up gateway with two devices, one of them off. Sessions end after `lasts` requests.
    pub async fn gateway(lasts: usize, keeps_dns: bool) -> (Unifi, Arc<Mutex<Vec<String>>>) {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (log, left, added) = (asked.clone(), Mutex::new(0usize), Mutex::new(vec![]));
        let start = serve_with(move |line, text| {
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
            let none = String::new;
            if line == "POST /api/auth/login" {
                log.lock().unwrap().push("sign in".into());
                if !body.contains(r#""password":"right""#) {
                    return (403, none(), "{}".into());
                }
                *left.lock().unwrap() = lasts;
                return (200, "Set-Cookie: TOKEN=abc; path=/; secure\r\nX-CSRF-Token: tok\r\n".into(), "{}".into());
            }
            let head = text.to_lowercase();
            let mut left = left.lock().unwrap();
            if *left == 0 || !head.contains("cookie: token=abc") {
                return (401, none(), "{}".into());
            }
            *left -= 1;
            let data = |d: String| (200, none(), format!(r#"{{"meta":{{"rc":"ok"}},"data":[{d}]}}"#));
            match line.trim_start_matches("GET /proxy/network").trim_start_matches("POST /proxy/network") {
                "/api/self/sites" => data(r#"{"name":"default","desc":"Default"}"#.into()),
                "/api/s/default/rest/user" if line.starts_with("GET") => {
                    let mut all = vec![r#"{"mac":"bc:24:11:00:00:01","name":"files","use_fixedip":true,"fixed_ip":"10.0.0.20","local_dns_record_enabled":true,"local_dns_record":"files-1.lan"}"#.to_string(), r#"{"mac":"bc:24:11:00:00:02","hostname":"tv","use_fixedip":false,"fixed_ip":"10.0.0.30"}"#.into()];
                    all.extend(added.lock().unwrap().iter().cloned());
                    data(all.join(","))
                }
                "/api/s/default/rest/user" => {
                    assert!(head.contains("x-csrf-token: tok"));
                    log.lock().unwrap().push(body.clone());
                    added.lock().unwrap().push(if keeps_dns { body.clone() } else { body.replace("local_dns", "x") });
                    data(body)
                }
                "/api/s/default/stat/sta" => data(r#"{"mac":"bc:24:11:00:00:02","hostname":"tv","ip":"10.0.0.21"}"#.into()),
                "/api/s/default/rest/networkconf" => data(r#"{"_id":"wan","purpose":"wan"},{"_id":"lan","ip_subnet":"10.0.0.1/24"},{"_id":"other","ip_subnet":"10.0.1.1/24"}"#.into()),
                "/v2/api/site/default/static-dns" => (200, none(), r#"[{"key":"nas.lan","record_type":"A","value":"10.0.0.22","enabled":true}]"#.into()),
                other => panic!("{other}"),
            }
        })
        .await;
        (Unifi::at(start, "crawlspace", "right", Arc::default()), asked)
    }

    fn new() -> Reservation {
        Reservation { name: "vm-photos-1".into(), mac: "BC:24:11:00:00:09".into(), ip: [10, 0, 0, 23].into(), dns: "photos-1.lan".into() }
    }

    #[tokio::test]
    async fn addresses_of_devices_that_are_off_count_too() {
        let (u, _) = gateway(99, true).await;
        let ips: Vec<String> = u.used().await.unwrap().iter().map(|i| i.to_string()).collect();
        assert_eq!(ips, ["10.0.0.20", "10.0.0.21", "10.0.0.22"]);
    }

    #[tokio::test]
    async fn adds_an_entry_once() {
        // the session ends in between
        let (u, asked) = gateway(7, true).await;
        assert_eq!(u.reserve(&new()).await, Ok(()));
        assert_eq!(u.reserve(&new()).await, Ok(()));
        let asked = asked.lock().unwrap();
        let written: Vec<Value> = asked.iter().filter(|a| *a != "sign in").map(|a| serde_json::from_str(a).unwrap()).collect();
        assert_eq!(written, [json!({"mac":"bc:24:11:00:00:09","name":"vm-photos-1","noted":true,"use_fixedip":true,"fixed_ip":"10.0.0.23","network_id":"lan","local_dns_record_enabled":true,"local_dns_record":"photos-1.lan"})]);
        assert_eq!(asked.iter().filter(|a| *a == "sign in").count(), 2);
    }

    #[tokio::test]
    async fn never_touches_what_is_there() {
        let (u, asked) = gateway(99, true).await;
        let bad: [(fn(&mut Reservation), &str); 8] = [
            (|r| r.mac = "BC:24:11:00:00:01".into(), "called files"),
            (|r| r.ip = [10, 0, 0, 20].into(), "belongs to files"),
            (|r| r.ip = [10, 0, 0, 21].into(), "belongs to tv"),
            (|r| r.ip = [10, 0, 0, 22].into(), "DNS record"),
            (|r| r.dns = "FILES-1.lan".into(), "DNS name"),
            (|r| r.dns = "nas.lan".into(), "DNS name"),
            (|r| r.ip = [10, 9, 0, 5].into(), "none of the networks"),
            (|r| r.ip = [10, 0, 0, 1].into(), "none of the networks"),
        ];
        for (change, why) in bad {
            let mut r = new();
            change(&mut r);
            match u.reserve(&r).await {
                Err(Fault::Taken(t)) => assert!(t.contains(why), "{t}"),
                other => panic!("{why}: {other:?}"),
            }
        }
        assert_eq!(*asked.lock().unwrap(), ["sign in"]);
    }

    #[tokio::test]
    async fn trouble_leaves_it_to_the_user() {
        let (u, _) = gateway(99, false).await;
        assert!(matches!(u.reserve(&new()).await, Err(Fault::Away(t)) if t.contains("but not with")));
        let (mut u, asked) = gateway(99, true).await;
        u.password = "wrong".into();
        assert!(matches!(u.reserve(&new()).await, Err(Fault::Away(t)) if t.contains("user name")));
        // (a wrong password is tried once, as UniFi locks the user out after a few)
        assert_eq!(asked.lock().unwrap().len(), 1);
        let u = Unifi::at("http://127.0.0.1:1".into(), "a", "b", Arc::default());
        assert_eq!(u.used().await, Err(away("UniFi does not answer.")));
        // another page at that name
        let start = serve_with(|_, _| (200, String::new(), "<html>".into())).await;
        assert!(matches!(Unifi::at(start, "a", "b", Arc::default()).used().await, Err(Fault::Away(_))));
    }

    #[test]
    fn the_token_can_be_inside_of_the_cookie() {
        use base64::Engine;
        let jwt = format!("x.{}.y", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"csrfToken":"inside"}"#));
        let answer = reqwest::Response::from(http::Response::builder().header("set-cookie", format!("TOKEN={jwt}; path=/")).body("").unwrap());
        let mut s = Session { cookies: vec![("TOKEN".into(), "old".into())], csrf: String::new() };
        s.take(&answer);
        assert_eq!((s.csrf.as_str(), s.cookies.len(), s.cookies[0].1 == jwt), ("inside", 1, true));
    }
}
