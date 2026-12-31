//! The tray icon, on a hidden window that also hears about theme changes.

use crate::app::sys::wide;
use crate::app::ui::{push, Cmd};
use crawlspace::core::machines::Dot;
use crate::app::theme;
use crawlspace::core::icon::render_icon;
use std::cell::RefCell;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 10;
/// Sent by a second Crawlspace start: open the main window.
pub const WM_SHOW: u32 = WM_APP + 11;
/// Sent by the installer: quit. Answers 1 when the app is in the middle of something.
const WM_LEAVE: u32 = WM_APP + 12;
const TRAY_ID: u32 = 1;
/// NIN_SELECT by keyboard (the windows crate has no name for it).
const NIN_KEY_SELECT: u32 = NIN_SELECT | 1;

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: RefCell<u32> = const { RefCell::new(0) };
}

pub struct Tray {
    pub hwnd: HWND,
    icon: HICON,
    dot: u32,
    tip: String,
}

thread_local! {
    /// The icons in use by size. Kept: drawing one makes a Windows object, and those run out.
    static APP_ICONS: RefCell<Vec<(u32, &'static str, HICON)>> = const { RefCell::new(Vec::new()) };
}

/// The chosen icon at `size` pixels. Shared: do not destroy it.
pub fn app_icon(size: u32) -> HICON {
    let id = theme::icon().id;
    APP_ICONS.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((_, _, h)) = c.iter().find(|(s, i, _)| *s == size && *i == id) {
            return *h;
        }
        let h = make_icon(size, None);
        c.push((size, id, h));
        h
    })
}

/// Gives a window the chosen icon, for its title bar, the taskbar and Alt+Tab.
pub fn set_window_icon(hwnd: HWND) {
    unsafe {
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
        for (which, base) in [(ICON_SMALL, 16), (ICON_BIG, 32)] {
            let h = app_icon(base * dpi / 96);
            SendMessageW(hwnd, WM_SETICON, WPARAM(which as usize), LPARAM(h.0 as isize));
        }
    }
}

pub fn make_icon(size: u32, dot: Option<u32>) -> HICON {
    let px = render_icon(theme::icon(), size, dot);
    unsafe {
        let bi = BITMAPV5HEADER {
            bV5Size: std::mem::size_of::<BITMAPV5HEADER>() as u32,
            bV5Width: size as i32,
            bV5Height: -(size as i32),
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5RedMask: 0x00ff0000,
            bV5GreenMask: 0x0000ff00,
            bV5BlueMask: 0x000000ff,
            bV5AlphaMask: 0xff000000,
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dc = GetDC(None);
        let color = CreateDIBSection(dc, &bi as *const _ as *const BITMAPINFO, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
        ReleaseDC(None, dc);
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
        }
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color);
        let _ = DeleteObject(mask);
        icon
    }
}

pub fn create() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = wide("CrawlspaceTray");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE::default(), PCWSTR(cls.as_ptr()), PCWSTR(cls.as_ptr()), WS_OVERLAPPED, 0, 0, 0, 0, None, None, hinst, None).expect("tray window");
        TASKBAR_CREATED.with(|t| *t.borrow_mut() = RegisterWindowMessageW(PCWSTR(wide("TaskbarCreated").as_ptr())));
        let tray = Tray { hwnd, icon: make_icon(icon_size(), Some(dot_color(Dot::Idle))), dot: dot_color(Dot::Idle), tip: "Crawlspace".into() };
        tray.add();
        TRAY.with(|t| *t.borrow_mut() = Some(tray));
    }
}

fn icon_size() -> u32 {
    unsafe { GetSystemMetrics(SM_CXSMICON).max(16) as u32 }
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

impl Tray {
    fn data(&self) -> NOTIFYICONDATAW {
        let mut d = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        copy_into(&mut d.szTip, &self.tip);
        d
    }

    fn redraw(&mut self) {
        let old = std::mem::replace(&mut self.icon, make_icon(icon_size(), Some(self.dot)));
        unsafe {
            let d = self.data();
            let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
            let _ = DestroyIcon(old);
        }
    }

    fn add(&self) {
        unsafe {
            let d = self.data();
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
            let mut v = d;
            v.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &v);
        }
    }
}

pub fn hwnd() -> HWND {
    TRAY.with(|t| t.borrow().as_ref().map(|t| t.hwnd).unwrap_or_default())
}

pub fn set_status(status: Dot, text: &str) {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            let dot = dot_color(status);
            let tip: String = format!("Crawlspace\n{text}").chars().take(120).collect();
            if (t.dot, &t.tip) != (dot, &tip) {
                t.dot = dot;
                t.tip = tip;
                t.redraw();
            }
        }
    });
}

fn dot_color(d: Dot) -> u32 {
    match d {
        Dot::Good => 0x22c55e,
        Dot::Busy => 0xf59e0b,
        Dot::Problem => 0xef4444,
        Dot::Idle => 0xb0b8be,
    }
}

/// Draws the tray icon again after another icon was picked.
pub fn icon_changed() {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.redraw();
        }
    });
}

/// A balloon / toast from the tray icon.
pub fn notify(title: &str, body: &str) {
    TRAY.with(|t| {
        if let Some(t) = t.borrow().as_ref() {
            let mut d = t.data();
            d.uFlags = NIF_INFO;
            copy_into(&mut d.szInfoTitle, title);
            copy_into(&mut d.szInfo, body);
            d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
            d.hBalloonIcon = app_icon(32);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
            }
        }
    });
}

pub fn remove() {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().take() {
            unsafe {
                let d = t.data();
                let _ = Shell_NotifyIconW(NIM_DELETE, &d);
                let _ = DestroyWindow(t.hwnd);
            }
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let tc = TASKBAR_CREATED.with(|t| *t.borrow());
    if msg == tc && tc != 0 {
        TRAY.with(|t| {
            if let Ok(t) = t.try_borrow() {
                if let Some(t) = t.as_ref() {
                    t.add();
                }
            }
        });
        return LRESULT(0);
    }
    match msg {
        WM_TRAY => {
            // Version 4 icons send several messages for one click: act on one of each kind.
            if matches!((lp.0 & 0xffff) as u32, WM_CONTEXTMENU | NIN_SELECT | NIN_KEY_SELECT) {
                push(Cmd::TrayClick);
            }
            LRESULT(0)
        }
        WM_SHOW => {
            push(Cmd::Show);
            LRESULT(0)
        }
        WM_LEAVE => LRESULT(!crate::app::ui::leave() as isize),
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED | WM_THEMECHANGED => {
            push(Cmd::ThemeChanged);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The middle of the tray icon on the screen, when Windows says.
pub fn icon_at() -> Option<POINT> {
    let id = NOTIFYICONIDENTIFIER { cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: hwnd(), uID: TRAY_ID, ..Default::default() };
    let r = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
    (r.right > r.left).then_some(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 })
}
