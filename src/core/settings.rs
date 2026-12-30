//! The settings file (%AppData%\Crawlspace\settings.json). Secrets are encrypted for the Windows
//! account by the app; this module only holds the shape, the defaults and the file handling.

use crate::core::appearance::Appearance;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    /// Never changes; also when the name or the address does.
    pub id: String,
    pub name: String,
    /// Host or host:port.
    pub address: String,
    /// Such as crawlspace@pve!app-1a2b
    pub token_id: String,
    /// Encrypted, base64.
    pub token_secret_enc: String,
    /// SHA-256 of the certificate seen at first contact, hex.
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub connections: Vec<Connection>,
    /// The user of the Ubuntu servers, for SSH.
    pub ssh_user: String,
    pub appearance: Appearance,
}

impl Settings {
    /// Reads the file. One that can't be read is kept beside the new one as settings.bad.json.
    pub fn load(path: &Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(path) else { return Settings::default() };
        match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                log::error!("settings file: {e}");
                let _ = std::fs::rename(path, path.with_file_name("settings.bad.json"));
                Settings::default()
            }
        }
    }

    /// Writes the file whole or not at all.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&new, path)
    }

    /// An id that no connection has yet.
    pub fn free_id(&self) -> String {
        (1..).map(|n| format!("proxmox-{n}")).find(|id| self.connections.iter().all(|c| &c.id != id)).unwrap()
    }
}

/// The address as typed, without https://, a path or spaces. Port 8006 is left out.
pub fn clean_address(typed: &str) -> Result<String, &'static str> {
    let a = typed.trim();
    let a = a.strip_prefix("https://").or_else(|| a.strip_prefix("http://")).unwrap_or(a);
    let a = a.split(['/', '?', '#']).next().unwrap_or("").trim_end_matches('.');
    let a = a.strip_suffix(":8006").unwrap_or(a);
    let (host, port) = a.split_once(':').unwrap_or((a, "8006"));
    if host.is_empty() {
        return Err("Type the server's address, such as 192.168.1.10.");
    }
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') || host.starts_with('-') || port.parse::<u16>().map_or(true, |p| p == 0) {
        return Err("This address does not look right. Use one like 192.168.1.10.");
    }
    Ok(a.to_lowercase())
}

/// Takes apart the line the Proxmox command shows: "user@realm!name=secret".
pub fn split_token(pasted: &str) -> Result<(String, String), &'static str> {
    const WRONG: &str = "This is not a whole token. Copy the line that starts with crawlspace@pve.";
    let t = pasted.trim();
    let t = t.strip_prefix("Token:").unwrap_or(t).trim();
    let (id, secret) = t.split_once('=').ok_or(WRONG)?;
    let ok_id = id.split_once('!').is_some_and(|(user, name)| user.contains('@') && !name.is_empty()) && id.chars().all(|c| c.is_ascii_alphanumeric() || "@!._-".contains(c));
    let ok_secret = secret.len() == 36 && secret.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if ok_id && ok_secret {
        Ok((id.into(), secret.into()))
    } else {
        Err(WRONG)
    }
}

/// What the token may do. Later versions of the app need more; the command can be run again.
const RIGHTS: &str = "VM.Audit,VM.PowerMgmt,VM.GuestAgent.Audit,Sys.Audit,Datastore.Audit";

/// The command for the Proxmox shell. It makes (or updates) a role and a user, and a new token
/// with `suffix` in its name, and shows the token as one line to copy.
pub fn proxmox_command(suffix: &str) -> String {
    format!(
        "pveum role add Crawlspace --privs \"{RIGHTS}\" 2>/dev/null || pveum role modify Crawlspace --privs \"{RIGHTS}\"; \
         pveum user add crawlspace@pve 2>/dev/null; \
         pveum acl modify / --users crawlspace@pve --roles Crawlspace && \
         pveum user token add crawlspace@pve app-{suffix} --privsep 0 --output-format json | \
         perl -MJSON -0ne '$t = decode_json($_); print qq(\\n), $t->{{q(full-tokenid)}}, q(=), $t->{{value}}, qq(\\n\\n)'"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(clean_address(" https://192.168.1.10:8006/#v1 "), Ok("192.168.1.10".into()));
        assert_eq!(clean_address("PVE.lan:443"), Ok("pve.lan:443".into()));
        for bad in ["", "a b", "x:0", "x:99999", "me@host", "-x"] {
            assert!(clean_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens() {
        let secret = "01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(split_token(&format!(" crawlspace@pve!app-1a2b={secret}\r\n")), Ok(("crawlspace@pve!app-1a2b".into(), secret.into())));
        for bad in ["", secret, "crawlspace@pve!x=short", "nobody=01234567-89ab-cdef-0123-456789abcdef"] {
            assert!(split_token(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn command_shows_the_token_as_one_line() {
        let c = proxmox_command("1a2b");
        assert!(c.contains("app-1a2b --privsep 0"));
        assert!(c.ends_with(r"print qq(\n), $t->{q(full-tokenid)}, q(=), $t->{value}, qq(\n\n)'"), "{c}");
        assert!(!c.contains('\n'));
    }

    #[test]
    fn file_round_trip_and_damage() {
        let dir = std::env::temp_dir().join(format!("crawlspace-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut s = Settings { ssh_user: "alex".into(), ..Default::default() };
        s.connections.push(Connection { id: s.free_id(), name: "Attic".into(), ..Default::default() });
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        assert_eq!(s.free_id(), "proxmox-2");
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(dir.join("settings.bad.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
