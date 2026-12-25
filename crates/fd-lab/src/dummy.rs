//! Programs that only exist to be closed: they behave like the kinds of programs people have open.

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

static KIND: AtomicU32 = AtomicU32::new(0);
const NORMAL: u32 = 0;
/// Hides next to the clock when its window is closed, and only ends when Windows asks.
const TRAY: u32 = 1;
/// Asks about unsaved work first.
const ASKS: u32 = 2;
/// Hides, and does not let Windows end it either.
const REFUSES: u32 = 3;

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let kind = KIND.load(Relaxed);
    unsafe {
        match (m, kind) {
            (WM_CLOSE, TRAY | REFUSES) => {
                let _ = ShowWindow(h, SW_HIDE);
                return LRESULT(0);
            }
            (WM_CLOSE, ASKS) => {
                if MessageBoxW(Some(h), w!("Save changes? (test program of Frame Doctor)"), w!("Dummy"), MB_YESNOCANCEL) == IDCANCEL {
                    return LRESULT(0);
                }
                let _ = DestroyWindow(h);
                return LRESULT(0);
            }
            (WM_QUERYENDSESSION, REFUSES) => return LRESULT(0),
            (WM_ENDSESSION, TRAY) if w.0 != 0 => {
                let _ = DestroyWindow(h);
                return LRESULT(0);
            }
            (WM_DESTROY, _) => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(h, m, w, l)
    }
}

/// Runs until it is closed, two minutes at most.
pub fn run(how: &str) {
    KIND.store(
        match how {
            "tray" => TRAY,
            "asks" => ASKS,
            "refuses" => REFUSES,
            _ => NORMAL,
        },
        Relaxed,
    );
    // Something to free: 60 MB that are used once and then never again.
    let memory: Vec<u8> = (0..60 << 20).map(|i| (i >> 12) as u8).collect();
    std::hint::black_box(&memory);
    unsafe {
        let inst = GetModuleHandleW(None).unwrap();
        let class = w!("FdDummy");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
        let title = HSTRING::from(format!("Frame Doctor dummy ({how})"));
        let h = CreateWindowExW(WS_EX_NOACTIVATE, class, &title, WS_OVERLAPPEDWINDOW, 60, 60, 420, 160, None, None, Some(inst.into()), None).unwrap();
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        SetTimer(Some(h), 1, 120_000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.message == WM_TIMER && m.hwnd == h {
                break;
            }
            DispatchMessageW(&m);
        }
    }
    drop(memory);
}
