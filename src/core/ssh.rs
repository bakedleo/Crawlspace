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

/// "alex@files.lan", or None when a part could be something else than a name.
pub fn target(user: &str, host: &str) -> Option<String> {
    (valid_user(user) && valid_host(host)).then(|| format!("{user}@{host}"))
}

/// Text in PowerShell's single quotes.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Opens a session and stays open afterwards.
pub fn open_script(target: &str, keys: &[String]) -> String {
    format!("$Host.UI.RawUI.WindowTitle = {}; ssh {}{target}", quoted(target), offered(keys))
}

/// For PowerShell: the key files that ssh offers to the server, or nothing for its own choice.
fn offered(keys: &[String]) -> String {
    keys.iter().map(|k| format!("-i {} ", quoted(k))).collect()
}

/// The same for ssh.exe itself. A call that names its key already stays as it is.
pub fn with_keys(args: &[String], keys: &[String]) -> Vec<String> {
    let own = args.iter().any(|a| a == "-i");
    keys.iter().filter(|_| !own).flat_map(|k| ["-i".to_string(), k.clone()]).chain(args.iter().cloned()).collect()
}

/// Runs on the server as the user, in a terminal: puts the key there, and then lets this one user
/// use sudo without a password, as on the servers that Crawlspace makes. sudo reads the password
/// from the terminal itself. The new file gets a name that sudo leaves out until it is checked,
/// so a mistake can't lock sudo.
const PUT_KEY: &str = r#"{
[ -r /etc/os-release ] && . /etc/os-release
if [ "$ID" != ubuntu ]; then echo 'This is not Ubuntu, so nothing was changed on it.'; exit 4; fi
umask 077
mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys || exit 1
grep -qF '@KEY@' ~/.ssh/authorized_keys || printf '\n%s\n' '@KEY@ crawlspace' >> ~/.ssh/authorized_keys || exit 1
echo 'The key is on the server.'
if ! command -v sudo >/dev/null; then echo 'This server has no sudo, so nothing else changed.'; exit 3; fi
free() { sudo -k -n true 2>/dev/null; }
if free; then echo 'sudo already works without a password.'; exit 0; fi
echo 'Now type the password of @USER@ for sudo. From then on sudo does not ask for it.'
sudo sh -c '
  new=$(mktemp /etc/sudoers.d/.crawlspace.XXXXXX) || exit 1
  printf "%s\n" "@USER@ ALL=(ALL:ALL) NOPASSWD:ALL" > "$new"
  chmod 440 "$new"
  if visudo -c -f "$new" >/dev/null; then mv -f "$new" /etc/sudoers.d/zz-crawlspace-@USER@; else rm -f "$new"; exit 1; fi
  if ! visudo -c >/dev/null; then rm -f /etc/sudoers.d/zz-crawlspace-@USER@; exit 1; fi'
if free; then echo 'sudo works without a password now.'; exit 0; fi
case " $(id -nG) " in
  *' sudo '*|*' admin '*|*' wheel '*|*' root '*) echo 'sudo still asks for a password. Close this window and try again.' ;;
  *) echo '@USER@ is not allowed to use sudo on this server. An administrator of it can change that with: usermod -aG sudo @USER@' ;;
esac
exit 3
} </dev/null
"#;

/// Puts the public key on the server and allows sudo without a password. The passwords are typed
/// in that window, into ssh and sudo themselves; the app never sees them. None if the key's file
/// holds something else than a key.
pub fn put_key_script(user: &str, target: &str, public_key: &str, keys: &[String]) -> Option<String> {
    // (its comment is left out: it can hold anything)
    let mut parts = public_key.split_whitespace();
    let (kind, key) = (parts.next()?, parts.next()?);
    let ok = |s: &str, more: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
    if !valid_user(user) || !ok(kind, "-@.") || !ok(key, "+/=") || key.len() < 40 {
        return None;
    }
    let script = PUT_KEY.replace("@KEY@", &format!("{kind} {key}")).replace("@USER@", user);
    // (Windows PowerShell loses double quotes on their way to a program, so there are none)
    let remote = format!("echo {} | base64 -d | sh", base64::engine::general_purpose::STANDARD.encode(script));
    Some(format!(
        "$Host.UI.RawUI.WindowTitle = {}; Write-Host {}; ssh {}-t -o StrictHostKeyChecking=accept-new {target} {}; \
         if ($LASTEXITCODE -eq 0) {{ Write-Host 'Done. You can close this window.' }} elseif ($LASTEXITCODE -ne 3 -and $LASTEXITCODE -ne 4) {{ Write-Host 'The key is not on the server yet. Close this window and try again.' }}",
        quoted(target),
        quoted(&format!("This puts the PC's key on {target} and lets {user} use sudo there without a password. If ssh asks for a password, type the one of {user}.")),
        offered(keys),
        quoted(&remote)
    ))
}

/// The arguments for powershell.exe that run `script` in a window.
pub fn powershell_args(script: &str) -> Vec<String> {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    vec!["-NoLogo".into(), "-NoExit".into(), "-EncodedCommand".into(), base64::engine::general_purpose::STANDARD.encode(utf16)]
}

/// Ends with 42 when sudo asks for a password.
const CHECK: &str = "sudo -k -n true 2>/dev/null || exit 42";

/// The arguments for ssh.exe that find out, without asking anything, whether the key works, and
/// whether sudo works without a password. `key` is the only one that counts, if it is given.
pub fn check_args(target: &str, key: Option<&str>) -> Vec<String> {
    let only = key.map(|k| ["-i", k, "-o", "IdentitiesOnly=yes"].map(String::from)).into_iter().flatten();
    only.chain(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-o", "StrictHostKeyChecking=accept-new", target, CHECK].map(String::from)).collect()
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
    root_args(address, key, &format!("affinity {vmid} {cpus}"))
}

/// The same key with another request to its script: "version", "updates" and so on.
pub fn root_args(address: &str, key: &str, ask: &str) -> Option<Vec<String>> {
    let host = address.split(':').next().unwrap_or_default();
    let mut a: Vec<String> = ["-i", key, "-o", "IdentitiesOnly=yes"].map(String::from).to_vec();
    a.extend(run_args(&target("root", host)?, ask));
    Some(a)
}

/// What a Proxmox server lets the app do as root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Root {
    /// The key is not there, or without its script.
    Nothing,
    /// Only processors, from the command of an earlier version of Crawlspace.
    Processors,
    /// Nightly backups and its own updates, too.
    Nightly,
    /// And stopping a backup that it started itself.
    Stops,
    /// And nightly backups at any time, for any number of days.
    All,
}

/// What the answer to "version" means. None: nobody knows, such as when SSH does not answer.
pub fn root_state(code: Option<i32>, stderr: &str) -> Option<Root> {
    match code {
        Some(0) if stderr.contains("crawlspace=4") => Some(Root::All),
        Some(0) if stderr.contains("crawlspace=3") => Some(Root::Stops),
        Some(0) if stderr.contains("crawlspace=2") => Some(Root::Nightly),
        _ => affinity_ready(code, stderr).map(|ready| if ready { Root::Processors } else { Root::Nothing }),
    }
}

/// The updates of a host: the packages, and whether it needs a restart.
pub fn read_updates(said: &str) -> Option<(Vec<String>, bool)> {
    said.lines().any(|l| l == "updates=1").then(|| (said.lines().filter_map(|l| l.strip_prefix("new=")).map(String::from).collect(), said.lines().any(|l| l == "restart=1")))
}

/// The same key asks for something that the script there refuses: that shows whether it is there.
/// None when nobody knows, such as when SSH does not answer.
pub fn affinity_ready(code: Option<i32>, stderr: &str) -> Option<bool> {
    match code {
        Some(255) | None => (key_state(code, stderr) == KeyState::NotThere).then_some(false),
        Some(2) => Some(true),
        // (a key without its script)
        Some(_) => Some(false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Works,
    /// The key works, but sudo wants a password.
    SudoAsks,
    NotThere,
    /// Another machine answers at this address, or it was installed again.
    HostChanged,
    NoAnswer,
}

/// What ssh's exit code and messages mean.
pub fn key_state(code: Option<i32>, stderr: &str) -> KeyState {
    if code == Some(0) {
        KeyState::Works
    } else if code == Some(42) {
        KeyState::SudoAsks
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
    fn what_root_allows() {
        assert_eq!([(Some(0), "crawlspace=4"), (Some(0), "crawlspace=3"), (Some(0), "crawlspace=2"), (Some(2), "not allowed"), (Some(255), "Permission denied"), (Some(255), "timed out")].map(|(c, t)| root_state(c, t)), [Some(Root::All), Some(Root::Stops), Some(Root::Nightly), Some(Root::Processors), Some(Root::Nothing), None]);
        assert_eq!(read_updates("new=pve-manager 9.1\nrestart=1\nupdates=1\n"), Some((vec!["pve-manager 9.1".into()], true)));
        assert_eq!(read_updates("new=x 1"), None);
    }

    #[test]
    fn only_plain_names_reach_a_command() {
        assert_eq!(target("alex", "files.lan").as_deref(), Some("alex@files.lan"));
        for (u, h) in [("a;b", "x"), ("alex", "x;y"), ("-o", "x"), ("alex", "-oProxyCommand=x"), ("", "x"), ("alex", ""), ("$(x)", "x"), ("alex", "a b")] {
            assert_eq!(target(u, h), None, "{u} {h}");
        }
    }

    #[test]
    fn an_imported_key_comes_first() {
        let keys = [r"C:\Users\O'Neil\.ssh\new".to_string(), r"C:\old".into()];
        assert!(open_script("alex@x", &keys).ends_with(r"ssh -i 'C:\Users\O''Neil\.ssh\new' -i 'C:\old' alex@x"));
        assert_eq!(with_keys(&["alex@x".into()], &keys)[..2], ["-i".to_string(), keys[0].clone()]);
        let own = affinity_args("a", "k", 1, "0").unwrap();
        assert_eq!(with_keys(&own, &keys), own);
        assert_eq!(check_args("alex@x", Some("k"))[..4], ["-i", "k", "-o", "IdentitiesOnly=yes"].map(String::from));
    }

    #[test]
    fn scripts_travel_as_utf16() {
        let a = powershell_args("ssh é");
        let raw = base64::engine::general_purpose::STANDARD.decode(&a[3]).unwrap();
        assert_eq!(raw, [b's', 0, b's', 0, b'h', 0, b' ', 0, 0xe9, 0]);
    }

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPuTh1sKeyIsMadeUpForTheTests0000000000000 O'Neil $(x)";

    #[test]
    fn the_command_for_the_server() {
        let s = put_key_script("alex", "alex@x", KEY, &[]).unwrap();
        assert!(!s.contains('"') && s.len() < 12_000, "{}", s.len());
        let packed = s.split("'echo ").nth(1).unwrap().split(' ').next().unwrap();
        let script = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(packed).unwrap()).unwrap();
        // (nothing of the comment travels)
        assert!(script.contains("0000 crawlspace'") && !script.contains("Neil") && !script.contains('@'), "{script}");
        for (user, key) in [("a;b", KEY), ("alex", "-----BEGIN OPENSSH PRIVATE KEY-----"), ("alex", ""), ("alex", "ssh-ed25519 AAAA'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")] {
            assert_eq!(put_key_script(user, "alex@x", key, &[]), None);
        }
    }

    #[test]
    fn messages_of_ssh() {
        assert_eq!(key_state(Some(0), ""), KeyState::Works);
        assert_eq!(affinity_ready(Some(2), "not allowed"), Some(true));
        assert_eq!(affinity_ready(Some(255), "root@x: Permission denied (publickey,password)."), Some(false));
        assert_eq!(affinity_ready(Some(255), "ssh: connect to host x port 22: Connection refused"), None);
        assert_eq!(key_state(Some(42), ""), KeyState::SudoAsks);
        assert_eq!(key_state(Some(255), "alex@x: Permission denied (publickey,password)."), KeyState::NotThere);
        assert_eq!(key_state(Some(255), "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @"), KeyState::HostChanged);
        assert_eq!(key_state(Some(255), "ssh: connect to host x port 22: Connection timed out"), KeyState::NoAnswer);
    }
}
