#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Crawlspace: Proxmox machines and Ubuntu servers from the Windows notification area.

#[cfg(not(windows))]
fn main() {
    eprintln!("Crawlspace runs on Windows only.");
}

#[cfg(windows)]
slint::include_modules!();

#[cfg(windows)]
mod app {
    pub mod frame;
    pub mod shortcuts;
    pub mod sys;
    pub mod theme;
    pub mod tray;
    pub mod ui;
    pub mod updater;
    pub mod view;
}

#[cfg(windows)]
fn main() {
    use app::{sys, tray, ui};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, PostMessageW, ASFW_ANY};

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    sys::init_logging();
    std::panic::set_hook(Box::new(|info| log::error!("crash: {info}")));

    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    // --demo shows made-up servers and leaves the settings alone; it can run beside the real one
    let demo = has("--demo");
    let after = |a: &str| args.iter().position(|x| x == a).and_then(|i| args.get(i + 1));
    // started by the version before, which waits for word that this one runs
    let after_update: Option<u32> = after("--after-update").and_then(|p| p.parse().ok());
    log::info!("Crawlspace {} starting{}", crawlspace::VERSION, if demo { " (demo)" } else { "" });

    if !demo {
        // one per person signed in; a second start opens the main window of the first
        let name = sys::wide("Local\\CrawlspaceSingleInstance");
        unsafe {
            let m = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
            if GetLastError() == ERROR_ALREADY_EXISTS && after_update.is_none() {
                let class = sys::wide("CrawlspaceTray");
                if let Ok(h) = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let _ = PostMessageW(h, tray::WM_SHOW, WPARAM(0), LPARAM(0));
                }
                return;
            }
            std::mem::forget(m);
        }
        app::updater::cleanup_old();
        app::shortcuts::update_uninstaller();
        sys::sync_installed_version();
    }

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
    // first of all: nothing can be handed to the event loop before this
    if let Err(e) = slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select() {
        log::error!("window system: {e}");
    }
    tray::create();
    ui::start(demo, !has("--autostart"), rt.handle().clone());
    // (--install is for the test in tools/try-installer.ps1: a version that lies ready)
    ui::start_updates(after_update, after("--install").cloned());
    if let Err(e) = slint::run_event_loop_until_quit() {
        log::error!("event loop: {e}");
    }
    ui::stop();
    log::info!("Crawlspace stopped");
    sys::end_process();
}
