//! The commands that open SSH and put the key on a server. They go to PowerShell as encoded
//! text, and names and addresses are checked first, so nothing in them can run as a command.

use base64::Engine;

/// A user name as Ubuntu allows it.
pub fn valid_user(u: &str) -> bool {
    !u.is_empty() && u.len() <= 32 && !u.starts_with('-') && u.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn valid_host(h: &str) -> bool {
    !h.is_empty() && !h.starts_with('-') && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':')
}

/// "alex@192.168.1.21", or None when a part could be something else than a name.
pub fn target(user: &str, host: &str) -> Option<String> {
    (valid_user(user) && valid_host(host)).then(|| format!("{user}@{host}"))
}

/// Text in PowerShell's single quotes.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Opens a session and stays open afterwards.
pub fn open_script(target: &str) -> String {
    format!("$Host.UI.RawUI.WindowTitle = {}; ssh {target}", quoted(target))
}

/// Puts the public key on the server. The password is typed in that window, into ssh itself; the
/// app never sees it.
pub fn put_key_script(target: &str, public_key: &str) -> String {
    // (Windows PowerShell loses double quotes on their way to a program, so there are none. The
    // empty line is for a file whose last line has no end.)
    let remote = r"umask 077; mkdir -p ~/.ssh; echo >> ~/.ssh/authorized_keys; tr -d '\r' >> ~/.ssh/authorized_keys";
    format!(
        "Write-Host {}; Get-Content -TotalCount 1 -LiteralPath {} | ssh -o StrictHostKeyChecking=accept-new {target} {}; \
         if ($LASTEXITCODE -eq 0) {{ Write-Host 'Done. You can close this window.' }} else {{ Write-Host 'The key is not on the server yet. Close this window and try again.' }}",
        quoted(&format!("Type the password of {target} once to put this PC's key on it.")),
        quoted(public_key),
        quoted(remote)
    )
}

/// The arguments for powershell.exe that run `script` in a window.
pub fn powershell_args(script: &str) -> Vec<String> {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    vec!["-NoLogo".into(), "-NoExit".into(), "-EncodedCommand".into(), base64::engine::general_purpose::STANDARD.encode(utf16)]
}

/// The arguments for ssh.exe that find out, without asking anything, whether the key works.
pub fn check_args(target: &str) -> Vec<String> {
    ["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-o", "StrictHostKeyChecking=accept-new", target, "exit"].map(String::from).to_vec()
}

/// The arguments for ssh.exe that run `command` on a server without asking anything.
pub fn run_args(target: &str, command: &str) -> Vec<String> {
    // (a long job may say nothing for minutes: ssh finds out by itself when the server is gone)
    let mut a = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-o", "ServerAliveInterval=15", "-o", "StrictHostKeyChecking=accept-new", "-T"].map(String::from).to_vec();
    a.extend([target.into(), command.into()]);
    a
}

/// The arguments for ssh.exe that let a machine run only on some processors. `key` is the key
/// that may do this on the Proxmox server and nothing else (settings::proxmox_command).
pub fn affinity_args(address: &str, key: &str, vmid: u32, cpus: &str) -> Option<Vec<String>> {
    let host = address.split(':').next().unwrap_or_default();
    let mut a: Vec<String> = ["-i", key, "-o", "IdentitiesOnly=yes"].map(String::from).to_vec();
    a.extend(run_args(&target("root", host)?, &format!("affinity {vmid} {cpus}")));
    Some(a)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Works,
    NotThere,
    /// Another machine answers at this address, or it was installed again.
    HostChanged,
    NoAnswer,
}

/// What ssh's exit and messages mean.
pub fn key_state(ok: bool, stderr: &str) -> KeyState {
    if ok {
        KeyState::Works
    } else if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") || stderr.contains("Host key verification failed") {
        KeyState::HostChanged
    } else if stderr.contains("Permission denied") || stderr.contains("Too many authentication failures") {
        KeyState::NotThere
    } else {
        KeyState::NoAnswer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_reach_a_command() {
        assert_eq!(target("alex", "192.168.1.21").as_deref(), Some("alex@192.168.1.21"));
        for (u, h) in [("a;b", "x"), ("alex", "x;y"), ("-o", "x"), ("alex", "-oProxyCommand=x"), ("", "x"), ("alex", ""), ("$(x)", "x"), ("alex", "a b")] {
            assert_eq!(target(u, h), None, "{u} {h}");
        }
    }

    #[test]
    fn scripts_travel_as_utf16() {
        let a = powershell_args("ssh é");
        let raw = base64::engine::general_purpose::STANDARD.decode(&a[3]).unwrap();
        assert_eq!(raw, [b's', 0, b's', 0, b'h', 0, b' ', 0, 0xe9, 0]);
    }

    #[test]
    fn a_folder_with_a_quote_stays_a_folder() {
        assert!(put_key_script("alex@x", r"C:\Users\O'Neil\.ssh\id_ed25519.pub").contains(r"'C:\Users\O''Neil\.ssh\id_ed25519.pub'"));
    }

    #[test]
    fn the_command_for_the_server_has_no_double_quotes() {
        assert!(!put_key_script("alex@x", "k.pub").contains('"'));
    }

    #[test]
    fn messages_of_ssh() {
        assert_eq!(key_state(true, ""), KeyState::Works);
        assert_eq!(key_state(false, "alex@x: Permission denied (publickey,password)."), KeyState::NotThere);
        assert_eq!(key_state(false, "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @"), KeyState::HostChanged);
        assert_eq!(key_state(false, "ssh: connect to host x port 22: Connection timed out"), KeyState::NoAnswer);
    }
}
