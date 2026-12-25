//! Small things the app needs from the Windows desktop: shortcuts that work inside a game, short
//! sounds, opening pages and folders, and starting itself with more rights.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Media::Audio::*;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentThreadId, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, last_error, wide};
use crate::{prep, windows};

// ----- shortcuts -----

/// A key with the keys held down next to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Windows' number of the key.
    pub key: u16,
}

impl Combo {
    pub fn label(self) -> String {
        let mut s = String::new();
        for (on, name) in [(self.ctrl, "Ctrl + "), (self.alt, "Alt + "), (self.shift, "Shift + ")] {
            if on {
                s += name;
            }
        }
        s + &key_name(self.key)
    }

    /// Plain letters and digits would be missing in the game and in every chat, so those need a
    /// second key next to them.
    pub fn is_usable(self) -> bool {
        let alone = !(self.ctrl || self.alt);
        let typing = matches!(self.key, 0x20 | 0x30..=0x39 | 0x41..=0x5A | 0xBA..=0xE2);
        let needed = matches!(self.key, VK_ESCAPE | VK_RETURN | VK_TAB | VK_BACK);
        self.key != 0 && !needed && !(alone && typing)
    }
}

fn key_name(k: u16) -> String {
    match k {
        VK_F1..=VK_F24 => format!("F{}", k - VK_F1 + 1),
        0x30..=0x39 | 0x41..=0x5A => (k as u8 as char).to_string(),
        VK_NUMPAD0..=VK_NUMPAD9 => format!("Num {}", k - VK_NUMPAD0),
        VK_PAUSE => "Pause".into(),
        VK_SCROLL => "Scroll Lock".into(),
        VK_INSERT => "Insert".into(),
        VK_DELETE => "Delete".into(),
        VK_HOME => "Home".into(),
        VK_END => "End".into(),
        VK_PRIOR => "Page Up".into(),
        VK_NEXT => "Page Down".into(),
        VK_UP => "Up".into(),
        VK_DOWN => "Down".into(),
        VK_LEFT => "Left".into(),
        VK_RIGHT => "Right".into(),
        VK_SPACE => "Space".into(),
        _ => format!("Key {k}"),
    }
}

/// Keys that Windows reports to this app whatever program is in front. The game does not get to
/// see them, and nothing is put into the game for it.
pub struct Shortcuts {
    thread: u32,
    keys: Sender<Vec<Option<Combo>>>,
    worked: Receiver<Vec<bool>>,
}

impl Shortcuts {
    /// `pressed` gets the place of the key in the list given to [`Shortcuts::set`].
    pub fn new(pressed: impl Fn(usize) + Send + 'static) -> Option<Shortcuts> {
        let (keys, new_keys) = channel::<Vec<Option<Combo>>>();
        let (tell, worked) = channel();
        let (tell_id, id) = channel();
        std::thread::Builder::new()
            .name("shortcuts".into())
            .spawn(move || {
                let mut m = MSG::default();
                // SAFETY: shortcuts and messages of this thread only.
                unsafe {
                    // The first call gives the thread its message queue.
                    PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                    let _ = tell_id.send(GetCurrentThreadId());
                    let mut n = 0;
                    while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                        if m.message == WM_HOTKEY {
                            pressed(m.wParam);
                        } else if m.message == WM_APP {
                            let Some(list) = new_keys.try_iter().last() else { continue };
                            for i in 0..n {
                                UnregisterHotKey(std::ptr::null_mut(), i);
                            }
                            n = list.len() as i32;
                            let ok = list
                                .iter()
                                .enumerate()
                                .map(|(i, c)| {
                                    let Some(c) = c else { return true };
                                    let mut with = MOD_NOREPEAT;
                                    for (on, flag) in [(c.ctrl, MOD_CONTROL), (c.alt, MOD_ALT), (c.shift, MOD_SHIFT)] {
                                        if on {
                                            with |= flag;
                                        }
                                    }
                                    RegisterHotKey(std::ptr::null_mut(), i as i32, with, c.key as u32) != 0
                                })
                                .collect();
                            let _ = tell.send(ok);
                        }
                    }
                }
            })
            .ok()?;
        Some(Shortcuts { thread: id.recv().ok()?, keys, worked })
    }

    /// Replaces all shortcuts. Returns for each whether Windows gave it to us; another program may
    /// already have it.
    pub fn set(&self, list: &[Option<Combo>]) -> Vec<bool> {
        let _ = self.keys.send(list.to_vec());
        // SAFETY: posts a plain message to our own thread.
        unsafe { PostThreadMessageW(self.thread, WM_APP, 0, 0) };
        self.worked.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or_else(|_| vec![false; list.len()])
    }
}

impl Drop for Shortcuts {
    fn drop(&mut self) {
        // SAFETY: as above; ends the loop.
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
    }
}

// ----- sounds -----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Start,
    Stop,
    /// A moment was marked.
    Mark,
    Problem,
}

/// Short soft tones as a sound file in memory: (pitch in Hz, length in seconds).
fn tones(list: &[(f32, f32)]) -> Vec<u8> {
    const RATE: f32 = 44_100.0;
    let mut s: Vec<i16> = Vec::new();
    for (hz, len) in list {
        let n = (len * RATE) as usize;
        s.extend((0..n).map(|i| {
            let t = i as f32 / RATE;
            // Fades in and out, so that it does not click.
            let edge = (t / 0.008).min((len - t) / 0.03).clamp(0.0, 1.0);
            let wave = (t * hz * std::f32::consts::TAU).sin() + 0.25 * (t * hz * 2.0 * std::f32::consts::TAU).sin();
            (wave * edge * 0.16 * i16::MAX as f32) as i16
        }));
    }
    let bytes = s.len() as u32 * 2;
    let mut w = Vec::with_capacity(44 + bytes as usize);
    w.extend(b"RIFF");
    w.extend((36 + bytes).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend((RATE as u32).to_le_bytes());
    w.extend((RATE as u32 * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(bytes.to_le_bytes());
    s.iter().for_each(|v| w.extend(v.to_le_bytes()));
    w
}

pub fn play(sound: Sound) {
    static WAVES: OnceLock<[Vec<u8>; 4]> = OnceLock::new();
    let w = WAVES.get_or_init(|| {
        [
            tones(&[(587.0, 0.11), (880.0, 0.2)]),
            tones(&[(880.0, 0.11), (587.0, 0.2)]),
            tones(&[(1175.0, 0.09)]),
            tones(&[(330.0, 0.16), (262.0, 0.26)]),
        ]
    });
    // SAFETY: the sound lives as long as the program, as playing in the background needs.
    unsafe { PlaySoundW(w[sound as usize].as_ptr() as *const u16, std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
}

// ----- opening things -----

/// Opens a folder, a web page or a page of the Windows settings, with the player's normal rights.
pub fn open(what: &str) -> Result<(), String> {
    prep::start(&format!(r"{}\explorer.exe", prep::windows_dir()), &format!("\"{what}\""))
}

/// Shows a file in its folder.
pub fn show_file(path: &Path) -> Result<(), String> {
    prep::start(&format!(r"{}\explorer.exe", prep::windows_dir()), &format!("/select,\"{}\"", path.display()))
}

/// Starts this app again with administrator rights. Windows asks the player first; an error means
/// that they said no.
pub fn start_as_admin(args: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (exe, args) = (wide(exe.as_os_str()), wide(args));
    // SAFETY: the strings are terminated and outlive the call.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), wide("runas").as_ptr(), exe.as_ptr(), args.as_ptr(), std::ptr::null(), SW_SHOWNORMAL) };
    // Values up to 32 are error numbers.
    if r as usize > 32 { Ok(()) } else { Err(last_error()) }
}

/// Is this the only running copy of the app? Keeps the answer true for as long as it runs. A copy
/// that is just closing gets `wait` to do so.
pub fn be_first(name: &str, wait: Duration) -> bool {
    let name = wide(format!(r"Local\{name}"));
    let began = Instant::now();
    loop {
        // SAFETY: the handle is left open on purpose, so that a second copy finds the name taken.
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            // A copy with more rights than this one does not even let its name be opened.
            if !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS {
                return true;
            }
            if !h.is_null() {
                CloseHandle(h);
            }
        }
        if began.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

/// Asks the copy of the app that is already open to come to the front. False if there is none.
pub fn call_open_copy(name: &str) -> bool {
    // SAFETY: plain calls on a handle that is closed again.
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide(format!(r"Local\{name}Show")).as_ptr());
        if h.is_null() {
            return false;
        }
        AllowSetForegroundWindow(ASFW_ANY);
        let ok = SetEvent(h) != 0;
        CloseHandle(h);
        ok
    }
}

/// Brings this app's own window to the front whenever a second copy calls.
pub fn listen_for_calls(name: &str) {
    let name = wide(format!(r"Local\{name}Show"));
    // SAFETY: the descriptor lives until the event has been made, the event for as long as the app.
    let event = unsafe {
        // This app has administrator rights, the second copy does not have them yet. So everybody
        // who is logged on may ring this bell, and do nothing else with it.
        let rules = wide("D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;0x100002;;;IU)");
        let mut d: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(rules.as_ptr(), SDDL_REVISION_1, &mut d, std::ptr::null_mut()) == 0 {
            return;
        }
        let a = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: d, bInheritHandle: 0 };
        let h = CreateEventW(&a, 0, 0, name.as_ptr());
        LocalFree(d);
        h
    };
    if event.is_null() {
        return;
    }
    let event = event as usize;
    std::thread::spawn(move || {
        // SAFETY: the event is never closed; a stale window handle makes the calls fail, nothing else.
        while unsafe { WaitForSingleObject(event as HANDLE, INFINITE) } == WAIT_OBJECT_0 {
            let Some(w) = windows::main_window(std::process::id()) else { continue };
            unsafe {
                let h = w.handle as HWND;
                if IsIconic(h) != 0 {
                    ShowWindow(h, SW_RESTORE);
                }
                SetForegroundWindow(h);
            }
        }
    });
}

static LAST_WORK: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Runs `work` when Windows shuts down or the player logs off. The app's own window does not get to
/// hear of that, it is simply ended.
pub fn before_shutdown(work: impl Fn() + Send + Sync + 'static) {
    unsafe extern "system" fn hear(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            WM_QUERYENDSESSION => 1,
            WM_ENDSESSION => {
                if w != 0
                    && let Some(f) = LAST_WORK.get()
                {
                    f();
                }
                0
            }
            // SAFETY: passes on what Windows sent.
            _ => unsafe { DefWindowProcW(h, m, w, l) },
        }
    }
    if LAST_WORK.set(Box::new(work)).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("shutdown".into()).spawn(|| {
        let class = wide("FrameDoctorShutdown");
        let c = WNDCLASSW { lpfnWndProc: Some(hear), lpszClassName: class.as_ptr(), ..Default::default() };
        let mut m = MSG::default();
        // SAFETY: a window of this thread that is never shown, and its messages. Messages about the
        // end of the session only reach real windows, not message-only ones.
        unsafe {
            RegisterClassW(&c);
            CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&m);
            }
        }
    });
}

/// A plain message of Windows, for the moments when the app's own window cannot say it.
pub fn tell(title: &str, text: &str) {
    // SAFETY: two terminated strings.
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND) };
}

/// `%LOCALAPPDATA%\FrameDoctor`: settings, recordings, and what has to be undone.
pub fn data_folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from).join("FrameDoctor")
}

/// Lets the player choose a file, starting in the downloads. Waits until that is done, so not for
/// the thread of the window.
pub fn choose_file(title: &str, kind: &str, endings: &str) -> Option<PathBuf> {
    // Name and pattern of each kind, all in one text with a zero after each.
    let filter: Vec<u16> = format!("{kind}\0{endings}\0").encode_utf16().chain([0]).collect();
    let (title, start) = (wide(title), wide(&downloads().display().to_string()));
    let mut path = [0u16; 4096];
    let mut o = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrInitialDir: start.as_ptr(),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT,
        ..Default::default()
    };
    // SAFETY: every text above lives until the end of this function.
    let ok = unsafe {
        let com = CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let ok = GetOpenFileNameW(&mut o) != 0;
        if com >= 0 {
            CoUninitialize();
        }
        ok
    };
    ok.then(|| PathBuf::from(from_wide(&path)))
}

/// Where the player's browser puts its files too.
pub fn downloads() -> PathBuf {
    let mut p: *mut u16 = std::ptr::null_mut();
    // SAFETY: Windows hands out a terminated string, which is given back after copying it.
    let known = unsafe {
        let ok = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut p) == 0 && !p.is_null();
        let s = ok.then(|| {
            let n = (0..).take_while(|i| *p.add(*i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        });
        CoTaskMemFree(p as *const _);
        s
    };
    known.map_or_else(|| std::env::var_os("USERPROFILE").map_or_else(|| PathBuf::from("."), |h| PathBuf::from(h).join("Downloads")), PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_downloads_folder_exists() {
        assert!(downloads().is_dir(), "{:?}", downloads());
    }

    #[test]
    fn only_one_copy_at_a_time() {
        let name = format!("FrameDoctorTest{}", std::process::id());
        assert!(!call_open_copy(&name));
        assert!(be_first(&name, Duration::ZERO));
        assert!(!be_first(&name, Duration::from_millis(100)));
        listen_for_calls(&name);
        assert!(call_open_copy(&name));
    }

    #[test]
    fn hears_of_a_shutdown() {
        let (tx, rx) = channel();
        before_shutdown(move || {
            let _ = tx.send(());
        });
        let class = wide("FrameDoctorShutdown");
        // SAFETY: a message to our own window. It only says that the session ends, nothing really ends.
        unsafe {
            let mut h = std::ptr::null_mut();
            for _ in 0..50 {
                h = FindWindowW(class.as_ptr(), std::ptr::null());
                if !h.is_null() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(SendMessageW(h, WM_QUERYENDSESSION, 0, 0), 1);
            SendMessageW(h, WM_ENDSESSION, 0, 0);
            assert!(rx.try_recv().is_err());
            SendMessageW(h, WM_ENDSESSION, 1, 0);
        }
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn names_of_keys() {
        assert_eq!(Combo { ctrl: true, shift: true, key: VK_F10, ..Default::default() }.label(), "Ctrl + Shift + F10");
        assert_eq!(Combo { alt: true, key: b'P' as u16, ..Default::default() }.label(), "Alt + P");
        assert!(Combo { key: VK_F9, ..Default::default() }.is_usable());
        assert!(!Combo { key: b'W' as u16, ..Default::default() }.is_usable());
        assert!(!Combo { shift: true, key: b'W' as u16, ..Default::default() }.is_usable());
        assert!(Combo { ctrl: true, key: b'W' as u16, ..Default::default() }.is_usable());
        assert!(!Combo { ctrl: true, key: VK_TAB, ..Default::default() }.is_usable());
        assert!(!Combo::default().is_usable());
    }

    #[test]
    fn a_shortcut_can_be_had_once() {
        let odd = Combo { ctrl: true, alt: true, shift: true, key: VK_F24 };
        let a = Shortcuts::new(|_| {}).unwrap();
        let b = Shortcuts::new(|_| {}).unwrap();
        assert_eq!(a.set(&[Some(odd), None]), [true, true]);
        assert_eq!(b.set(&[Some(odd)]), [false]);
        assert_eq!(a.set(&[None]), [true]);
        assert_eq!(b.set(&[Some(odd)]), [true]);
    }

    #[test]
    fn sound_files_are_whole() {
        let w = tones(&[(440.0, 0.1)]);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(w.len(), 44 + 4410 * 2);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 8820);
    }
}
