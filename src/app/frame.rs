//! What the two windows need from Windows itself: their handles, frames, and who is in front.

pub use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The window in front of all others.
pub fn front() -> HWND {
    unsafe { GetForegroundWindow() }
}

pub fn to_front(h: HWND) {
    let _ = unsafe { SetForegroundWindow(h) };
}

/// Whether a mouse button went down since the last call, or is down, outside of a window.
pub fn pressed_outside(h: HWND) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    let (mut at, mut r) = (Default::default(), Default::default());
    unsafe {
        let pressed = [VK_LBUTTON, VK_RBUTTON].map(|k| GetAsyncKeyState(k.0 as i32) != 0).contains(&true);
        pressed && GetCursorPos(&mut at).is_ok() && GetWindowRect(h, &mut r).is_ok() && !(r.left..r.right).contains(&at.x) | !(r.top..r.bottom).contains(&at.y)
    }
}

/// The native window, once there is one.
pub fn hwnd_of(w: &slint::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = w.window_handle();
    let h = handle.window_handle().ok()?;
    match h.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// The panel has rounded corners and no button on the taskbar.
pub fn panel_frame(h: HWND, dark: bool) {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let want = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
        if ex != want {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want);
        }
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let dark = dark as i32;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
    }
}

pub fn bring_to_front(w: &slint::Window) {
    w.set_minimized(false);
    if let Some(h) = hwnd_of(w) {
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }
}

/// The button of the mouse that goes back. And a key that nothing on the page has the focus for, as
/// after the page with the pressed button went away, goes to the window.
pub fn listen(w: &slint::Window, back: impl Fn() + 'static, keys: impl Fn() + 'static) {
    use slint::winit_030::{winit::event::{ElementState, MouseButton, WindowEvent}, EventResult, WinitWindowAccessor};
    w.on_winit_window_event(move |window, e| {
        match e {
            WindowEvent::MouseInput { state, button: MouseButton::Back, .. } => {
                if *state == ElementState::Pressed {
                    back();
                }
                return EventResult::PreventDefault;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if i_slint_core::window::WindowInner::from_pub(window).focus_item.borrow().upgrade().is_none() {
                    keys();
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });
}
