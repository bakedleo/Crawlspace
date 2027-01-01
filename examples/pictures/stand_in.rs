//! In place of what the app asks Windows for, so that its demo runs without Windows and a screen.

pub mod frame {
    /// What ui.rs compares and keeps as a number.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct HWND(pub *mut core::ffi::c_void);
    impl Default for HWND {
        fn default() -> HWND {
            HWND(std::ptr::null_mut())
        }
    }
    pub fn front() -> HWND {
        HWND::default()
    }
    pub fn to_front(_: HWND) {}
    pub fn pressed_outside(_: HWND) -> bool {
        false
    }
    // (any will do: the app tries again until there is one)
    pub fn hwnd_of(_: &slint::Window) -> Option<HWND> {
        Some(HWND::default())
    }
    pub fn panel_frame(_: HWND, _: bool) {}
    pub fn listen(_: &slint::Window, _: impl Fn() + 'static, _: impl Fn() + 'static) {}
    pub fn bring_to_front(_: &slint::Window) {}
}

pub mod theme {
    use crawlspace::core::appearance::{palette as colors, Appearance};
    pub use crawlspace::core::appearance::Palette;
    use crawlspace::core::icon::{icon_style, IconStyle};
    use std::cell::{Cell, RefCell};

    thread_local! {
        static USED: RefCell<Appearance> = RefCell::new(Appearance::default());
        pub static DARK: Cell<bool> = const { Cell::new(false) };
    }
    pub fn set_appearance(a: &Appearance) {
        USED.with(|u| *u.borrow_mut() = a.clone());
    }
    pub fn refresh() -> bool {
        true
    }
    pub fn palette() -> Palette {
        let dark = DARK.with(|d| d.get());
        USED.with(|u| colors(u.borrow().seed(), dark, if dark { 0x4cc2ff } else { 0x005fb8 }))
    }
    pub fn icon() -> &'static IconStyle {
        USED.with(|u| icon_style(&u.borrow().icon))
    }
}

pub mod tray {
    use super::frame::HWND;
    use crawlspace::core::machines::Dot;
    pub fn create() {}
    pub fn remove() {}
    pub fn icon_at() -> Option<()> {
        None
    }
    pub fn icon_changed() {}
    pub fn notify(_: &str, _: &str) {}
    pub fn set_status(_: Dot, _: &str) {}
    pub fn set_window_icon(_: HWND) {}
}

pub mod shortcuts {
    pub fn sync(_: &'static crawlspace::core::icon::IconStyle) {}
}

pub mod updater {
    use crawlspace::core::problem::Problem;
    #[allow(dead_code)]
    pub enum UpdateMsg {
        UpToDate,
        Available { version: String, notes: String },
        Ready { version: String, notes: String },
        Failed(Problem),
    }
    pub fn check(_: &tokio::runtime::Handle, _: bool, _: Vec<String>, _: bool) {}
    pub fn tidy(_: Vec<String>, _: Option<String>) {}
    pub fn install(_: &str, _: &[String]) -> anyhow::Result<bool> {
        Ok(false)
    }
    pub fn signal_started(_: u32) {}
}

pub mod sys {
    use anyhow::{anyhow, Result};
    use std::path::{Path, PathBuf};

    pub struct Area {
        pub right: i32,
        pub bottom: i32,
    }
    fn none<T>() -> Result<T> {
        Err(anyhow!("not in the pictures"))
    }
    fn folder() -> PathBuf {
        std::env::temp_dir().join("crawlspace-pictures")
    }
    pub fn work_area(_: Option<()>) -> (Area, f32) {
        (Area { right: 1920, bottom: 1040 }, 1.0)
    }
    pub fn config_dir() -> PathBuf {
        folder()
    }
    pub fn data_dir() -> PathBuf {
        folder()
    }
    pub fn exe_dir() -> PathBuf {
        folder()
    }
    pub fn icon_face() -> String {
        std::env::var("CRAWLSPACE_ICON_FONT").unwrap_or("Segoe Fluent Icons".into())
    }
    pub fn protect(_: &str) -> Result<String> {
        none()
    }
    pub fn unprotect(_: &str) -> Result<String> {
        none()
    }
    pub fn autostart_enabled() -> bool {
        true
    }
    pub fn set_autostart(_: bool) -> Result<()> {
        Ok(())
    }
    pub fn open_url(_: &str) {}
    pub fn open_in_notepad(_: &Path) {}
    pub fn set_title_bar(_: super::frame::HWND, _: bool, _: u32, _: u32) {}
    pub fn end_process() -> ! {
        std::process::exit(0)
    }
    pub fn copy_text(_: &str) -> Result<()> {
        Ok(())
    }
    pub fn copy_secret(_: &str) -> Result<u32> {
        Ok(1)
    }
    pub fn take_back(_: u32) {}
    pub fn powershell(_: &str) -> Result<()> {
        none()
    }
    pub fn remote_desktop(_: &str) -> Result<()> {
        none()
    }
    pub fn ssh_quiet(_: &[String]) -> Result<(Option<i32>, String)> {
        none()
    }
    pub fn affinity_key() -> Result<(PathBuf, String)> {
        none()
    }
    pub fn public_key() -> Option<PathBuf> {
        Some(folder().join("id_ed25519.pub"))
    }
    pub fn imported() -> Option<PathBuf> {
        None
    }
    pub fn use_key(_: &str) -> bool {
        true
    }
    pub fn key_files() -> Vec<String> {
        vec![]
    }
    pub fn keep_key(_: &str, _: Option<&str>) -> Result<String> {
        none()
    }
    pub fn clipboard() -> Option<String> {
        None
    }
    pub fn pick_file(_: &str) -> Option<PathBuf> {
        None
    }
    pub fn pick_place(_: &str, _: &str) -> Option<PathBuf> {
        None
    }
    pub fn make_key() -> Result<()> {
        Ok(())
    }
    pub fn is_full_screen() -> bool {
        false
    }

    pub struct WindowsDns;
    impl crawlspace::net::names::Dns for WindowsDns {
        fn name(&self, _: std::net::IpAddr) -> Option<String> {
            None
        }
        fn addresses(&self, _: &str) -> Vec<std::net::IpAddr> {
            vec![]
        }
    }
    pub struct WindowsSsh;
    impl crawlspace::net::create::Ssh for WindowsSsh {
        fn run(&self, _: &[String], _: &str) -> std::io::Result<crawlspace::net::create::Said> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
        fn forget(&self, _: &str) {}
        fn known(&self, _: &str) -> bool {
            true
        }
    }
}
