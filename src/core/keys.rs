//! A private key that the user brings along: what it is, and how it is kept for ssh.

use ssh_key::{LineEnding, PrivateKey};

#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    /// The private key in OpenSSH's own format without a passphrase, and its public half.
    Whole { private: String, public: String },
    /// An older format that only ssh-keygen reads: the text as it goes into a file.
    Older(String),
    /// It has a passphrase, and none was given.
    Locked,
}

/// Reads what was pasted or was in a file. Err says what it is instead, for the user.
pub fn read(text: &str, passphrase: &str) -> Result<Key, &'static str> {
    // (a password manager may indent it, or give it Windows' line ends)
    let text = text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n") + "\n";
    if text.starts_with("PuTTY-User-Key-File") {
        return Err("This is a key of PuTTY (.ppk), which Windows' own ssh can't read. Open it in PuTTYgen, pick Conversions > Export OpenSSH key, and import that file.");
    }
    if ["ssh-", "ecdsa-", "sk-", "---- BEGIN SSH2 PUBLIC", "-----BEGIN PUBLIC"].iter().any(|s| text.starts_with(s)) {
        return Err("This is the public half of a key. Import the private one, which starts with BEGIN and PRIVATE KEY.");
    }
    if !text.starts_with("-----BEGIN ") || !text.contains("PRIVATE KEY-----") || !text.trim_end().ends_with("PRIVATE KEY-----") {
        return Err("This is not a private SSH key. It starts with BEGIN and ends with END PRIVATE KEY.");
    }
    if !text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        return if text.contains("ENCRYPTED") {
            Err("This older format can't be opened with its passphrase here. Turn it into the new one first with: ssh-keygen -p -f and the file.")
        } else {
            Ok(Key::Older(text))
        };
    }
    let broken = "The key is damaged or was not copied whole.";
    let mut key = PrivateKey::from_openssh(&text).map_err(|_| broken)?;
    if key.is_encrypted() {
        if passphrase.is_empty() {
            return Ok(Key::Locked);
        }
        key = key.decrypt(passphrase).map_err(|_| "This is not the passphrase of the key.")?;
    }
    if key.algorithm().as_str().starts_with("sk-") {
        return Err("This key needs its security key at every sign-in, so Crawlspace can't work with it by itself.");
    }
    let private = key.to_openssh(LineEnding::LF).map_err(|_| broken)?.to_string();
    let public = key.public_key().to_openssh().map_err(|_| broken)?;
    Ok(Key::Whole { private, public })
}

/// Whether two lines hold the same public key.
pub fn same(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.split_whitespace().nth(1).map(String::from);
    bare(a).is_some() && bare(a) == bare(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up key: plain, with the passphrase "open sesame", and its public half.
    fn made_up() -> [String; 3] {
        let k = PrivateKey::from(ssh_key::private::Ed25519Keypair::from_seed(&[7; 32]));
        let text = |k: &PrivateKey| k.to_openssh(LineEnding::LF).unwrap().to_string();
        let locked = k.encrypt(&mut ssh_key::rand_core::OsRng, "open sesame").unwrap();
        [text(&k), text(&locked), k.public_key().to_openssh().unwrap()]
    }

    #[test]
    fn a_key_with_and_without_a_passphrase() {
        let [plain, locked, known] = made_up();
        for (text, pass) in [(plain.clone(), ""), (plain.replace('\n', "\r\n  "), ""), (locked.clone(), "open sesame")] {
            let Ok(Key::Whole { private, public }) = read(&text, pass) else { panic!("{:?}", read(&text, pass).is_ok()) };
            assert!(same(&public, &known));
            // and what is kept can be read again
            assert!(matches!(read(&private, ""), Ok(Key::Whole { public, .. }) if same(&public, &known)));
        }
        assert_eq!(read(&locked, ""), Ok(Key::Locked));
        assert!(read(&locked, "wrong").unwrap_err().contains("passphrase"));
    }

    #[test]
    fn what_is_not_a_private_key() {
        let [plain, _, known] = made_up();
        assert!(read("PuTTY-User-Key-File-3: ssh-ed25519", "").unwrap_err().contains("PuTTYgen"));
        assert!(read(&known, "").unwrap_err().contains("public half"));
        for bad in ["", "hello", "-----BEGIN CERTIFICATE-----\nAA\n-----END CERTIFICATE-----"] {
            assert!(read(bad, "").unwrap_err().contains("not a private"));
        }
        assert!(read(&plain[..200], "").is_err());
        let old = |mid: &str| format!("-----BEGIN RSA PRIVATE KEY-----\n{mid}\n-----END RSA PRIVATE KEY-----");
        assert!(matches!(read(&old("AAAA"), ""), Ok(Key::Older(_))));
        assert!(read(&old("Proc-Type: 4,ENCRYPTED\nAAAA"), "x").unwrap_err().contains("ssh-keygen -p"));
    }
}
