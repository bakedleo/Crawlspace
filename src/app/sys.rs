//! Small Windows services: folders, the log, encryption, the registry, the clipboard, programs.

use anyhow::{anyhow, Result};
use base64::Engine;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL, POINT, RECT};
use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
/// %AppData%\Crawlspace (settings); CRAWLSPACE_HOME overrides it for tests.
pub fn config_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("CRAWLSPACE_HOME") {
        let d = PathBuf::from(h).join("config");
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("Crawlspace");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// %LocalAppData%\Crawlspace (the log).
pub fn data_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("CRAWLSPACE_HOME") {
        let d = PathBuf::from(h).join("data");
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("Crawlspace");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------- logging

struct FileLog {
    file: Mutex<Option<std::fs::File>>,
}

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info || m.target().starts_with("crawlspace")
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("{} {:5} {}: {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"), r.level(), r.target(), r.args());
        if let Ok(mut g) = self.file.lock() {
            if let Some(f) = g.as_mut() {
                let _ = f.write_all(line.as_bytes());
            }
        }
        if cfg!(debug_assertions) {
            eprint!("{line}");
        }
    }
    fn flush(&self) {}
}

pub fn init_logging() {
    let path = data_dir().join("crawlspace.log");
    // keep the log small: start over above 2 MB, keeping one old copy
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, data_dir().join("crawlspace.old.log"));
    }
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let logger = Box::leak(Box::new(FileLog { file: Mutex::new(file) }));
    let _ = log::set_logger(logger);
    log::set_max_level(log::LevelFilter::Debug);
}

// ---------------------------------------------------------------- DPAPI

pub fn protect(plain: &str) -> Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    unsafe {
        let bytes = plain.as_bytes();
        let input = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, &HSTRING::from("Crawlspace"), None, None, None, 0, &mut out)?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as _));
        Ok(base64::engine::general_purpose::STANDARD.encode(v))
    }
}

pub fn unprotect(enc: &str) -> Result<String> {
    if enc.is_empty() {
        return Ok(String::new());
    }
    let data = base64::engine::general_purpose::STANDARD.decode(enc)?;
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut out).map_err(|e| anyhow!("cannot decrypt (made on another PC or user?): {e}"))?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as _));
        Ok(String::from_utf8(v)?)
    }
}

// ---------------------------------------------------------------- autostart

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_enabled() -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), 0, KEY_READ, &mut key).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(key, &HSTRING::from("Crawlspace"), None, None, None, None).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

pub fn set_autostart(on: bool) -> Result<()> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), 0, KEY_SET_VALUE, &mut key).ok()?;
        let r = if on {
            let exe = std::env::current_exe()?;
            let v = wide(&format!("\"{}\" --autostart", exe.display()));
            let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
            RegSetValueExW(key, &HSTRING::from("Crawlspace"), 0, REG_SZ, Some(bytes))
        } else {
            RegDeleteValueW(key, &HSTRING::from("Crawlspace"))
        };
        let _ = RegCloseKey(key);
        r.ok()?;
        Ok(())
    }
}

pub fn open_url(url: &str) {
    let u = wide(url);
    let verb = wide("open");
    unsafe {
        ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(u.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// For a text file without an extension, which Windows would ask about.
pub fn open_in_notepad(path: &Path) {
    let notepad = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join("notepad.exe");
    if let Err(e) = std::process::Command::new(notepad).arg(path).spawn() {
        log::warn!("open {}: {e}", path.display());
    }
}

fn reg_read_string(key: HKEY, name: &str) -> Option<String> {
    unsafe {
        let mut len = 0u32;
        RegQueryValueExW(key, &HSTRING::from(name), None, None, None, Some(&mut len)).ok().ok()?;
        let mut buf = vec![0u16; (len as usize / 2) + 1];
        let mut len2 = (buf.len() * 2) as u32;
        RegQueryValueExW(key, &HSTRING::from(name), None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut len2)).ok().ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{C20706E6-D810-42CC-BAA9-0D2F5E752ABD}_is1";

/// When this copy was put in place by the installer, keeps the version shown in
/// Apps and Features in step after a self-update (the updater swaps files in the install folder).
pub fn sync_installed_version() {
    if set_uninstall_values(&[("DisplayVersion", crawlspace::VERSION), ("DisplayName", "Crawlspace")]) {
        log::info!("Apps and Features entry now shows {}", crawlspace::VERSION);
        // Windows caches an exe's icon by path: after an update it must look again
        if let Ok(exe) = std::env::current_exe() {
            crate::app::shortcuts::refresh(&exe);
            crate::app::shortcuts::refresh_all();
        }
    }
}

/// The icon of Crawlspace in the list of installed apps.
pub fn set_installed_icon(ico: &std::path::Path) {
    set_uninstall_values(&[("DisplayIcon", &ico.to_string_lossy())]);
}

/// The uninstaller Windows starts for this copy.
pub fn installed_uninstaller() -> Option<PathBuf> {
    let s = reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, "UninstallString")?;
    let p = PathBuf::from(s.trim().trim_matches('"'));
    let ours = p.file_name()?.to_string_lossy().to_lowercase();
    (ours.starts_with("unins") && ours.ends_with(".exe")).then_some(p)
}

/// True when this exe is the one the installer put on this PC.
pub fn is_installed_copy() -> bool {
    let Some(loc) = reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, "InstallLocation").filter(|l| !l.is_empty()) else { return false };
    PathBuf::from(loc.trim_end_matches('\\')).canonicalize().ok() == exe_dir().canonicalize().ok()
}

/// Writes values of the installer's entry in Windows; only from the installed copy, and only when
/// one differs. True when written.
fn set_uninstall_values(values: &[(&str, &str)]) -> bool {
    if !is_installed_copy() || values.iter().all(|(n, v)| reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, n).as_deref() == Some(*v)) {
        return false;
    }
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), 0, KEY_SET_VALUE, &mut key).is_err() {
            return false;
        }
        for (name, value) in values {
            let v = wide(value);
            let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
            let _ = RegSetValueExW(key, &HSTRING::from(*name), 0, REG_SZ, Some(bytes));
        }
        let _ = RegCloseKey(key);
    }
    true
}

/// Reads a string value under `root\path` (None if missing).
pub fn reg_string(root: HKEY, path: &str, name: &str) -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(root, &HSTRING::from(path), 0, KEY_READ, &mut key).ok().ok()?;
        let v = reg_read_string(key, name);
        let _ = RegCloseKey(key);
        v
    }
}

/// Reads a DWORD value under `root\path` (None if missing).
pub fn reg_dword(root: HKEY, path: &str, name: &str) -> Option<u32> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(root, &HSTRING::from(path), 0, KEY_READ, &mut key).ok().ok()?;
        let mut v = 0u32;
        let mut len = 4u32;
        let r = RegQueryValueExW(key, &HSTRING::from(name), None, None, Some(&mut v as *mut u32 as *mut u8), Some(&mut len));
        let _ = RegCloseKey(key);
        r.ok().ok().map(|_| v)
    }
}

/// Title bar in the theme's colors (Windows 11; Windows 10 only takes light or dark).
pub fn set_title_bar(hwnd: windows::Win32::Foundation::HWND, dark: bool, bg: u32, text: u32) {
    use windows::Win32::Graphics::Dwm::*;
    let set = |attr, v: u32| unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, &v as *const u32 as *const _, 4);
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark as u32);
    set(DWMWA_CAPTION_COLOR, colorref(bg));
    set(DWMWA_TEXT_COLOR, colorref(text));
}

/// Ends the process once everything is saved and closed. A normal exit runs the unload code of
/// every DLL, and one of them can block there for good: the process stays and keeps the exe locked.
pub fn end_process() -> ! {
    use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    log::logger().flush();
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}

fn colorref(rgb: u32) -> u32 {
    (rgb & 0xff) << 16 | (rgb & 0xff00) | rgb >> 16
}

/// The symbol font of this Windows. Both have the same codes.
pub fn icon_face() -> &'static str {
    let fluent = reg_string(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts", "Segoe Fluent Icons (TrueType)").is_some();
    if fluent {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

/// The free part of the screen that holds `at` (or of the main one), and its scale.
pub fn work_area(at: Option<POINT>) -> (RECT, f32) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let m = match at {
            Some(p) => MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
        };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (mi.rcWork, x as f32 / 96.0)
    }
}

pub fn copy_text(text: &str) -> Result<()> {
    copy(text, false)
}

/// Copies a secret: Windows keeps it out of the clipboard history and off other devices. Returns
/// what take_back needs.
pub fn copy_secret(text: &str) -> Result<u32> {
    copy(text, true)?;
    Ok(unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() })
}

/// Empties the clipboard, if nothing else was copied since.
pub fn take_back(number: u32) {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard};
    unsafe {
        if GetClipboardSequenceNumber() == number && OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

fn copy(text: &str, secret: bool) -> Result<()> {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let put = |format: u32, data: &[u8]| -> Result<()> {
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
            let p = GlobalLock(mem) as *mut u8;
            if p.is_null() {
                return Err(anyhow!("no memory"));
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(mem);
            SetClipboardData(format, HANDLE(mem.0))?;
        }
        Ok(())
    };
    let bytes: Vec<u8> = wide(text).iter().flat_map(|c| c.to_le_bytes()).collect();
    unsafe {
        OpenClipboard(None)?;
        let r = (|| -> Result<()> {
            EmptyClipboard()?;
            if secret {
                // (first, so that the text is never there without them)
                for name in ["ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
                    let format = RegisterClipboardFormatW(windows::core::PCWSTR(wide(name).as_ptr()));
                    if format == 0 {
                        return Err(anyhow!("no clipboard format {name}"));
                    }
                    put(format, &0u32.to_le_bytes())?;
                }
            }
            put(CF_UNICODETEXT.0 as u32, &bytes)
        })();
        let _ = CloseClipboard();
        r
    }
}

const CREATE_NEW_CONSOLE: u32 = 0x10;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system32() -> PathBuf {
    std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32")
}

/// Windows' own OpenSSH, or whatever is on the path.
fn openssh(exe: &str) -> PathBuf {
    let p = system32().join("OpenSSH").join(exe);
    if p.exists() {
        p
    } else {
        PathBuf::from(exe)
    }
}

/// Opens a PowerShell window (in Windows Terminal, where that is the default) that runs `script`.
pub fn powershell(script: &str) -> Result<()> {
    let exe = system32().join(r"WindowsPowerShell\v1.0\powershell.exe");
    let home = std::env::var_os("USERPROFILE").unwrap_or_default();
    Command::new(exe).args(crawlspace::core::ssh::powershell_args(script)).current_dir(home).creation_flags(CREATE_NEW_CONSOLE).spawn()?;
    Ok(())
}

/// Windows' own program for it. It asks for the user and the password, and keeps them if told to.
pub fn remote_desktop(name: &str) -> Result<()> {
    if !crawlspace::core::ssh::valid_host(name) {
        return Err(anyhow!("not a name"));
    }
    Command::new(system32().join("mstsc.exe")).arg(format!("/v:{name}")).spawn()?;
    Ok(())
}

/// Runs ssh without a window; whether it went well, and its messages.
pub fn ssh_quiet(args: &[String]) -> Result<(Option<i32>, String)> {
    let out = Command::new(openssh("ssh.exe")).args(args).stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).output()?;
    Ok((out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

/// Asks DNS the way Windows is set up to.
pub struct WindowsDns;

impl crawlspace::net::names::Dns for WindowsDns {
    fn name(&self, ip: std::net::IpAddr) -> Option<String> {
        use windows::Win32::Networking::WinSock::{GetNameInfoW, NI_NAMEREQD, SOCKADDR, SOCKADDR_IN, AF_INET, IN_ADDR, IN_ADDR_0};
        // (Rust starts Windows' network functions at its first own use of them)
        static START: std::sync::Once = std::sync::Once::new();
        START.call_once(|| drop(std::net::UdpSocket::bind("127.0.0.1:0")));
        let std::net::IpAddr::V4(ip) = ip else { return None };
        let a = SOCKADDR_IN { sin_family: AF_INET, sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(ip.octets()) } }, ..Default::default() };
        let mut name = [0u16; 256];
        let r = unsafe { GetNameInfoW(&a as *const _ as *const SOCKADDR, windows::Win32::Networking::WinSock::socklen_t(std::mem::size_of::<SOCKADDR_IN>() as i32), Some(&mut name), None, NI_NAMEREQD as i32) };
        (r == 0).then(|| String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]))
    }

    /// Past Windows' own memory, which keeps saying for minutes that a new name is unknown.
    fn addresses(&self, name: &str) -> Vec<std::net::IpAddr> {
        use windows::Win32::NetworkManagement::Dns::{DnsFree, DnsFreeRecordList, DnsQuery_W, DNS_QUERY_BYPASS_CACHE, DNS_RECORDA, DNS_TYPE_A};
        let mut all: *mut DNS_RECORDA = std::ptr::null_mut();
        let name = HSTRING::from(name);
        let r = unsafe { DnsQuery_W(&name, DNS_TYPE_A, DNS_QUERY_BYPASS_CACHE, None, &mut all, None) };
        let mut found = vec![];
        let mut one = all;
        while !one.is_null() {
            let record = unsafe { &*one };
            // (an alias comes with the address that it stands for)
            if record.wType == DNS_TYPE_A.0 {
                found.push(std::net::IpAddr::V4(u32::from_be(unsafe { record.Data.A.IpAddress }).into()));
            }
            one = record.pNext;
        }
        if !all.is_null() {
            unsafe { DnsFree(Some(all as *const _), DnsFreeRecordList) };
        }
        if r.0 != 0 {
            log::debug!("DNS: {}", r.0);
        }
        found
    }

    fn ping(&self, ip: std::net::Ipv4Addr) -> bool {
        use windows::Win32::NetworkManagement::IpHelper::{IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY};
        let Ok(h) = (unsafe { IcmpCreateFile() }) else { return false };
        // room for one answer with its data, and for an error message
        let mut answer = [0u64; 32];
        let n = unsafe { IcmpSendEcho(h, u32::from_ne_bytes(ip.octets()), b"Crawlspace".as_ptr() as *const _, 10, None, answer.as_mut_ptr() as *mut _, 256, 700) };
        let status = unsafe { (*(answer.as_ptr() as *const ICMP_ECHO_REPLY)).Status };
        let _ = unsafe { IcmpCloseHandle(h) };
        n > 0 && status == 0
    }
}

/// Windows' ssh, for making a machine.
pub struct WindowsSsh;

fn ssh(args: &[String], input: &str) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let mut c = Command::new(openssh("ssh.exe")).args(crawlspace::core::ssh::with_keys(args, &key_files())).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW).spawn()?;
    if let Some(mut i) = c.stdin.take() {
        // (ssh that ended already says why itself)
        let _ = i.write_all(input.as_bytes());
    }
    Ok(c)
}

impl crawlspace::net::create::Ssh for WindowsSsh {
    fn run(&self, args: &[String], input: &str) -> std::io::Result<crawlspace::net::create::Said> {
        let out = ssh(args, input)?.wait_with_output()?;
        Ok(crawlspace::net::create::Said { code: out.status.code(), messages: String::from_utf8_lossy(&out.stderr).into_owned(), output: String::from_utf8_lossy(&out.stdout).into_owned() })
    }

    fn follow(&self, args: &[String], input: &str, limit: std::time::Duration, line: &mut dyn FnMut(&str)) -> std::io::Result<crawlspace::net::create::Said> {
        use std::io::{BufRead, BufReader, Read};
        use std::sync::mpsc::RecvTimeoutError;
        let end = std::time::Instant::now() + limit;
        let mut c = ssh(args, input)?;
        let (out, err) = (c.stdout.take(), c.stderr.take());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in out.into_iter().flat_map(|o| BufReader::new(o).split(b'\n')).map_while(Result::ok) {
                if tx.send(String::from_utf8_lossy(&l).trim_end_matches('\r').to_string()).is_err() {
                    break;
                }
            }
        });
        let messages = std::thread::spawn(move || {
            let mut all = vec![];
            let _ = err.map(|mut e| e.read_to_end(&mut all));
            String::from_utf8_lossy(&all).into_owned()
        });
        let mut output = String::new();
        let late = loop {
            match rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
                Ok(l) => {
                    line(&l);
                    output += &(l + "\n");
                }
                Err(e) => break e == RecvTimeoutError::Timeout,
            }
        };
        if late {
            log::warn!("ssh: no end after {} s", limit.as_secs());
            let _ = c.kill();
        }
        let code = c.wait()?.code().filter(|_| !late);
        Ok(crawlspace::net::create::Said { code, messages: messages.join().unwrap_or_default(), output })
    }

    fn known(&self, name: &str) -> bool {
        use crawlspace::net::names::Dns;
        !WindowsDns.addresses(name).is_empty()
    }

    fn forget(&self, address: &str) {
        let r = Command::new(openssh("ssh-keygen.exe")).args(["-R", address]).stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).output();
        if let Err(e) = r {
            log::warn!("ssh-keygen: {e}");
        }
    }
}

/// The key that may set processor affinity on the Proxmox servers and nothing else: its file, and
/// the public half as one line. Made at first use.
pub fn affinity_key() -> Result<(PathBuf, String)> {
    let file = config_dir().join("cluster_affinity_key");
    let public = file.with_extension("pub");
    if !file.exists() || !public.exists() {
        let _ = std::fs::remove_file(&file);
        new_key(&file, "crawlspace-affinity")?;
    }
    Ok((file, std::fs::read_to_string(public)?.trim().to_string()))
}

/// The public key of this PC that ssh uses by itself, if there is one.
pub fn public_key() -> Option<PathBuf> {
    if let Some(k) = imported() {
        return Some(PathBuf::from(format!("{}.pub", k.display())));
    }
    own_key()
}

static IMPORTED: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// The private key that the user imported, while it is the one to use.
pub fn imported() -> Option<PathBuf> {
    IMPORTED.read().unwrap().clone()
}

fn ssh_dir() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| anyhow!("no user folder"))?).join(".ssh"))
}

/// Uses the key with this file name in .ssh, or with "" the PC's own. False when it is gone.
pub fn use_key(name: &str) -> bool {
    let file = ssh_dir().ok().map(|d| d.join(name)).filter(|f| !name.is_empty() && f.exists() && f.with_file_name(format!("{name}.pub")).exists());
    let there = file.is_some() || name.is_empty();
    *IMPORTED.write().unwrap() = file;
    there
}

/// The keys to offer: the imported one, and then the PC's own, for servers that only have that
/// one. Empty without an imported one, as ssh finds its own by itself.
pub fn key_files() -> Vec<String> {
    let Some(k) = imported() else { return vec![] };
    let own = own_key().map(|p| p.with_extension(""));
    [Some(k), own].into_iter().flatten().map(|p| p.to_string_lossy().into_owned()).collect()
}

/// Keeps an imported key in .ssh under a name that is not there yet, for this Windows account
/// only, and returns the name. `older` is one whose public half ssh-keygen has to tell.
pub fn keep_key(private: &str, public: Option<&str>) -> Result<String> {
    use std::io::Write;
    let dir = ssh_dir()?;
    std::fs::create_dir_all(&dir)?;
    let taken = |n: &String| dir.join(n).exists() || dir.join(format!("{n}.pub")).exists();
    let name = (1..).map(|i| if i == 1 { "crawlspace_imported".to_string() } else { format!("crawlspace_imported_{i}") }).find(|n| !taken(n)).unwrap();
    let file = dir.join(&name);
    let kept = (|| {
        // (empty until nobody else can read it)
        std::fs::OpenOptions::new().write(true).create_new(true).open(&file)?;
        let user = std::env::var("USERNAME")?;
        let domain = std::env::var("USERDOMAIN").map(|d| format!("{d}\\{user}")).unwrap_or(user);
        let out = Command::new(system("icacls.exe")).arg(&file).args(["/inheritance:r", "/grant:r", &format!("{domain}:F")]).creation_flags(CREATE_NO_WINDOW).output()?;
        if !out.status.success() {
            return Err(anyhow!("icacls: {:?}", out.status.code()));
        }
        std::fs::OpenOptions::new().write(true).open(&file)?.write_all(private.as_bytes())?;
        let public = match public {
            Some(p) => p.to_string(),
            None => {
                let out = Command::new(openssh("ssh-keygen.exe")).args(["-y", "-P", "", "-f"]).arg(&file).stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).output()?;
                if !out.status.success() {
                    return Err(anyhow!("ssh-keygen can't read the key: {:?}", out.status.code()));
                }
                String::from_utf8(out.stdout)?
            }
        };
        std::fs::write(dir.join(format!("{name}.pub")), format!("{}\n", public.trim()))?;
        Ok(())
    })();
    if let Err(e) = kept {
        let _ = std::fs::remove_file(&file);
        return Err(e);
    }
    Ok(name)
}

/// A program of Windows itself.
fn system(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join(name)
}

/// The text in the clipboard.
pub fn clipboard() -> Option<String> {
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT.0 as u32).ok().and_then(|h| {
            let mem = windows::Win32::Foundation::HGLOBAL(h.0);
            let p = GlobalLock(mem) as *const u16;
            if p.is_null() {
                return None;
            }
            let all = std::slice::from_raw_parts(p, GlobalSize(mem) / 2);
            let text = String::from_utf16_lossy(&all[..all.iter().position(|c| *c == 0).unwrap_or(all.len())]);
            let _ = GlobalUnlock(mem);
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

/// Lets the user pick a file. Waits for that, so not on the UI thread.
pub fn pick_file(title: &str) -> Option<PathBuf> {
    file_dialog(title, None)
}

/// Where the user wants to keep a file, which may be there already: Windows asks about that.
pub fn pick_place(title: &str, name: &str) -> Option<PathBuf> {
    file_dialog(title, Some(name))
}

fn file_dialog(title: &str, save: Option<&str>) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OPENFILENAMEW};
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let filter: Vec<u16> = if save.is_some() { "Settings\0*.json\0\0" } else { "All Files\0*.*\0\0" }.encode_utf16().collect();
    let end: Vec<u16> = "json\0".encode_utf16().collect();
    let mut name = [0u16; 1024];
    for (to, c) in name.iter_mut().zip(save.unwrap_or_default().encode_utf16().take(200)) {
        *to = c;
    }
    let mut o = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(name.as_mut_ptr()),
        nMaxFile: name.len() as u32,
        lpstrTitle: windows::core::PCWSTR(title.as_ptr()),
        lpstrDefExt: if save.is_some() { windows::core::PCWSTR(end.as_ptr()) } else { windows::core::PCWSTR::null() },
        Flags: OFN_HIDEREADONLY | OFN_NOCHANGEDIR | if save.is_some() { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST },
        ..Default::default()
    };
    unsafe { if save.is_some() { GetSaveFileNameW(&mut o) } else { GetOpenFileNameW(&mut o) } }.as_bool().then(|| std::ffi::OsString::from_wide(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]).into())
}

/// The key that ssh uses by itself.
fn own_key() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("USERPROFILE")?).join(".ssh");
    // (the order in which ssh tries them)
    ["id_rsa", "id_ecdsa", "id_ed25519"].iter().rev().filter(|n| dir.join(n).exists()).map(|n| dir.join(format!("{n}.pub"))).find(|p| p.exists())
}

pub fn make_key() -> Result<()> {
    let dir = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| anyhow!("no user folder"))?).join(".ssh");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("id_ed25519");
    if file.exists() {
        // never over a key that is there
        return Err(anyhow!("{} exists, but its .pub file does not", file.display()));
    }
    new_key(&file, "crawlspace")
}

fn new_key(file: &std::path::Path, comment: &str) -> Result<()> {
    let out = Command::new(openssh("ssh-keygen.exe")).args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"]).arg(file).stdin(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW).output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(anyhow!("ssh-keygen: {}", String::from_utf8_lossy(&out.stderr)))
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn an_imported_key_is_kept_beside_the_others() {
        let home = std::env::temp_dir().join(format!("crawlspace-keys-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::env::set_var("USERPROFILE", &home);
        make_key().unwrap();
        let own = home.join(".ssh").join("id_ed25519");
        let before = std::fs::read_to_string(&own).unwrap();
        let known = std::fs::read_to_string(own.with_extension("pub")).unwrap();
        // ssh-keygen tells the public half only if nobody else can read the file
        for name in ["crawlspace_imported", "crawlspace_imported_2"] {
            assert_eq!(keep_key(&before, None).unwrap(), name);
            let public = std::fs::read_to_string(home.join(".ssh").join(format!("{name}.pub"))).unwrap();
            assert!(crawlspace::core::keys::same(&public, &known));
        }
        assert!(keep_key("no key", None).is_err() && !home.join(".ssh").join("crawlspace_imported_3").exists());
        assert!(key_files().is_empty() && use_key("crawlspace_imported"));
        assert_eq!(key_files().len(), 2);
        assert!(public_key().unwrap().ends_with("crawlspace_imported.pub"));
        assert!(!use_key("gone") && public_key().unwrap().ends_with("id_ed25519.pub"));
        assert_eq!(std::fs::read_to_string(&own).unwrap(), before);
        let _ = std::fs::remove_dir_all(home);
    }
}

/// A game, a film or a presentation fills the screen, so a notification would be in the way.
pub fn is_full_screen() -> bool {
    use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| [QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN].contains(&s))
}
