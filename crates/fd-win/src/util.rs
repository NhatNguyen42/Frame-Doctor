//! Small helpers shared by the Windows code: wide strings, clock, errors, privileges.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// A NUL-terminated UTF-16 copy of `s`, ready to hand to a Windows call.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Reads a NUL-terminated UTF-16 string out of a fixed buffer.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Reads a NUL-terminated UTF-16 string from a raw pointer.
///
/// # Safety
/// `p` must be null or point to a NUL-terminated UTF-16 string.
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: the caller promises a terminated string.
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

/// Turns a Windows error code into a readable sentence.
pub fn win_error(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

pub fn last_error() -> String {
    // SAFETY: no arguments, always callable.
    win_error(unsafe { GetLastError() })
}

/// A moment in the player's time zone: the day ("Dec 25") and the time as Windows writes it there.
pub fn local_time(unix: i64) -> (String, String) {
    use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = (unix + 11_644_473_600) as u64 * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut here) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let (mut day, mut time) = ([0u16; 40], [0u16; 40]);
    // SAFETY: plain conversions between structures of our own; buffer lengths are passed.
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut here);
        GetDateFormatEx(wide("en-US").as_ptr(), 0, &here, wide("MMM d").as_ptr(), day.as_mut_ptr(), day.len() as i32, std::ptr::null());
        GetTimeFormatEx(std::ptr::null(), TIME_NOSECONDS, &here, std::ptr::null(), time.as_mut_ptr(), time.len() as i32);
    }
    (from_wide(&day), from_wide(&time))
}

/// Performance-counter ticks per second.
pub fn qpc_freq() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    *FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: writes one i64.
        unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    })
}

/// The performance counter now.
pub fn qpc_now() -> i64 {
    let mut t = 0i64;
    // SAFETY: writes one i64.
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

/// Is this process running with administrator rights?
pub fn is_elevated() -> bool {
    // SAFETY: plain token query on our own process; the handle is closed below.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut info as *mut _ as *mut _,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && info.TokenIsElevated != 0
    }
}

/// Switches one privilege of our own process on or off. Returns whether it worked.
pub fn set_privilege(name: &str, on: bool) -> bool {
    // SAFETY: standard token adjustment on our own process.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut tp = TOKEN_PRIVILEGES::default();
        tp.PrivilegeCount = 1;
        tp.Privileges[0].Attributes = if on { SE_PRIVILEGE_ENABLED } else { 0 };
        let found = LookupPrivilegeValueW(std::ptr::null(), wide(name).as_ptr(), &mut tp.Privileges[0].Luid);
        let mut ok = false;
        if found != 0 {
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
            ok = GetLastError() == ERROR_SUCCESS;
        }
        CloseHandle(token);
        ok
    }
}

/// Windows build number, for example 26300.
pub fn windows_build() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| crate::nt::os_version().2)
}

/// A quick hasher for the small whole-number keys used while tracing. The maps are looked up
/// hundreds of thousands of times per second, where the standard hasher would show.
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        // The low bits pick the slot, so mix the high ones down.
        self.0 ^ (self.0 >> 32)
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u16(&mut self, v: u16) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_i64(&mut self, v: i64) {
        self.write_u64(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

pub type FastMap<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<FastHasher>>;

/// Drops items from the front of a time-ordered list while they are too old.
pub fn trim_front<T>(q: &mut std::collections::VecDeque<T>, old: impl Fn(&T) -> bool) {
    while q.front().is_some_and(&old) {
        q.pop_front();
    }
}

/// Puts the current thread ahead of everything else until dropped. Measuring takes little time but
/// must not wait: on a PC that is out of processor power, that wait would be part of the result.
pub struct Urgent(i32);

impl Urgent {
    pub fn now() -> Urgent {
        use windows_sys::Win32::System::Threading::*;
        // SAFETY: acts on the current thread only.
        unsafe {
            let t = GetCurrentThread();
            let old = GetThreadPriority(t);
            SetThreadPriority(t, THREAD_PRIORITY_TIME_CRITICAL);
            Urgent(old)
        }
    }
}

impl Drop for Urgent {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::*;
        // SAFETY: as above.
        unsafe { SetThreadPriority(GetCurrentThread(), self.0) };
    }
}
