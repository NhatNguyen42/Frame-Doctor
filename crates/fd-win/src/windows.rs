//! The windows on the desktop, and whose they are.

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_CLOAKED, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::from_wide;

#[derive(Clone, Debug, Default)]
pub struct Window {
    pub handle: isize,
    pub pid: u32,
    pub title: String,
    pub width: i32,
    pub height: i32,
    /// Something a person would call a window: visible, with a title, not a helper.
    pub real: bool,
}

/// Colours the frame of our own window, which must belong to this thread. A dark window on a PC that
/// is set to light otherwise often keeps a white title bar, with white buttons on it.
pub fn colour_frame(dark: bool, fill: [u8; 3], text: [u8; 3]) {
    unsafe extern "system" fn each(h: HWND, look: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `look` is the array below, alive during the call. Each value has four bytes.
        unsafe {
            let look = &*(look as *const [u32; 3]);
            // Windows 10 only knows the first one, and turns down the others.
            for (what, value) in [DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR].into_iter().zip(look) {
                DwmSetWindowAttribute(h, what as u32, value as *const u32 as *const _, 4);
            }
        }
        1
    }
    let number = |c: [u8; 3]| u32::from_le_bytes([c[0], c[1], c[2], 0]);
    let look = [dark as u32, number(fill), number(text)];
    // SAFETY: calls the function above for each window of this thread, before it returns.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), &look as *const [u32; 3] as LPARAM) };
}

/// Every top-level window. Reads only what the window manager itself knows; the programs behind
/// the windows are not touched.
pub fn all() -> Vec<Window> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `out` is the vector passed to EnumWindows below, alive during the call.
        unsafe {
            let out = &mut *(out as *mut Vec<Window>);
            let mut w = Window { handle: h as isize, ..Default::default() };
            GetWindowThreadProcessId(h, &mut w.pid);
            let mut buf = [0u16; 256];
            // Reads the stored title and never waits for the program. Asking the window itself would hang
            // on our own while the app is closing.
            InternalGetWindowText(h, buf.as_mut_ptr(), buf.len() as i32);
            w.title = from_wide(&buf);
            let mut r = RECT::default();
            GetWindowRect(h, &mut r);
            (w.width, w.height) = (r.right - r.left, r.bottom - r.top);
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut _, 4);
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            w.real = IsWindowVisible(h) != 0 && cloaked == 0 && !w.title.is_empty() && style & WS_EX_TOOLWINDOW == 0 && GetWindow(h, GW_OWNER).is_null();
            out.push(w);
        }
        1
    }
    let mut out: Vec<Window> = Vec::new();
    // SAFETY: the callback only runs during this call.
    unsafe { EnumWindows(Some(each), &mut out as *mut _ as LPARAM) };
    out
}

/// The main window of a program: its biggest real one.
pub fn main_window(pid: u32) -> Option<Window> {
    all().into_iter().filter(|w| w.pid == pid && w.width > 100).max_by_key(|w| (w.real, w.width as i64 * w.height as i64))
}

/// Name of the screen a window is on, like `\\.\DISPLAY1`.
pub fn screen_of(handle: isize) -> String {
    let mut m = MONITORINFOEXW::default();
    m.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: a stale window handle only gives the nearest screen; the size is set for the longer form.
    unsafe { GetMonitorInfoW(MonitorFromWindow(handle as HWND, MONITOR_DEFAULTTONEAREST), &mut m as *mut MONITORINFOEXW as *mut MONITORINFO) };
    from_wide(&m.szDevice)
}
