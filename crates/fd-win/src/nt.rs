//! Read-only system information straight from ntdll.
//!
//! These calls describe every process and thread on the PC without opening a handle to any of
//! them, which is what keeps this app away from games that run under an anti-cheat.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

use crate::util::{from_wide, wide};

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut u8, len: u32, ret_len: *mut u32) -> i32;
    fn NtSetSystemInformation(class: u32, info: *mut u8, len: u32) -> i32;
    fn NtQueryTimerResolution(max: *mut u32, min: *mut u32, current: *mut u32) -> i32;
    fn RtlGetVersion(info: *mut OsVersion) -> i32;
}

const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC0000004_u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC0000023_u32 as i32;

#[repr(C)]
struct OsVersion {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    csd: [u16; 128],
}

/// (major, minor, build)
pub fn os_version() -> (u32, u32, u32) {
    let mut v = OsVersion { size: size_of::<OsVersion>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    // SAFETY: the struct has the documented layout and its size is set.
    unsafe { RtlGetVersion(&mut v) };
    (v.major, v.minor, v.build)
}

/// The system timer resolution in milliseconds: (coarsest, finest, current).
pub fn timer_resolution_ms() -> (f32, f32, f32) {
    let (mut max, mut min, mut cur) = (0u32, 0u32, 0u32);
    // SAFETY: writes three u32.
    unsafe { NtQueryTimerResolution(&mut max, &mut min, &mut cur) };
    (max as f32 / 10_000.0, min as f32 / 10_000.0, cur as f32 / 10_000.0)
}

fn query_growing(class: u32, start: usize) -> Option<Vec<u64>> {
    // u64 elements keep the buffer 8-byte aligned for the structures inside.
    let mut buf: Vec<u64> = vec![0; start / 8];
    for _ in 0..12 {
        let mut need = 0u32;
        // SAFETY: the buffer is as long as we say.
        let st = unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32, &mut need) };
        if st == 0 {
            return Some(buf);
        }
        if st != STATUS_INFO_LENGTH_MISMATCH && st != STATUS_BUFFER_TOO_SMALL {
            return None;
        }
        let want = (need as usize).max(buf.len() * 8) + 128 * 1024;
        buf = vec![0; want / 8 + 1];
    }
    None
}

#[repr(C)]
struct RawProcess {
    next: u32,
    threads: u32,
    private_ws: i64,
    hard_faults: u32,
    threads_peak: u32,
    cycles: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    name: UnicodeString,
    base_priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    key: usize,
    peak_virtual: usize,
    virtual_size: usize,
    page_faults: u32,
    peak_ws: usize,
    ws: usize,
    quota: [usize; 4],
    pagefile: usize,
    peak_pagefile: usize,
    private_pages: usize,
    read_ops: i64,
    write_ops: i64,
    other_ops: i64,
    read_bytes: i64,
    write_bytes: i64,
    other_bytes: i64,
}

#[repr(C)]
struct RawThread {
    kernel_time: i64,
    user_time: i64,
    create_time: i64,
    wait_time: u32,
    start_address: usize,
    pid: usize,
    tid: usize,
    priority: i32,
    base_priority: i32,
    context_switches: u32,
    state: u32,
    wait_reason: u32,
}

#[derive(Clone, Debug)]
pub struct ThreadInfo {
    pub tid: u32,
    /// Total processor time in 100 ns units.
    pub cpu_time: i64,
}

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent: u32,
    pub session: u32,
    pub name: String,
    pub create_time: i64,
    /// Total processor time in 100 ns units.
    pub cpu_time: i64,
    pub working_set: u64,
    pub private_working_set: u64,
    pub private_bytes: u64,
    pub hard_faults: u32,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub base_priority: i32,
    pub threads: Vec<ThreadInfo>,
}

/// Every process on the PC, with its threads when `with_threads` is set.
pub fn processes(with_threads: bool) -> Vec<ProcessInfo> {
    let Some(buf) = query_growing(5, 1024 * 1024) else { return Vec::new() };
    let base = buf.as_ptr() as *const u8;
    let total = buf.len() * 8;
    let mut out = Vec::with_capacity(400);
    let mut off = 0usize;
    loop {
        if off + size_of::<RawProcess>() > total {
            break;
        }
        // SAFETY: Windows filled the buffer with a chain of these records; bounds checked above.
        let p = unsafe { &*(base.add(off) as *const RawProcess) };
        let name = if p.name.buffer.is_null() || p.name.length == 0 {
            if p.pid == 0 { "Idle".to_string() } else { "System".to_string() }
        } else {
            // SAFETY: the name points into the same buffer, `length` is in bytes.
            unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p.name.buffer, p.name.length as usize / 2)) }
        };
        let mut threads = Vec::new();
        if with_threads {
            let toff = off + size_of::<RawProcess>();
            for i in 0..p.threads as usize {
                let o = toff + i * size_of::<RawThread>();
                if o + size_of::<RawThread>() > total {
                    break;
                }
                // SAFETY: bounds checked above.
                let t = unsafe { &*(base.add(o) as *const RawThread) };
                threads.push(ThreadInfo { tid: t.tid as u32, cpu_time: t.kernel_time + t.user_time });
            }
        }
        out.push(ProcessInfo {
            pid: p.pid as u32,
            parent: p.parent as u32,
            session: p.session,
            name,
            create_time: p.create_time,
            cpu_time: p.user_time + p.kernel_time,
            working_set: p.ws as u64,
            private_working_set: p.private_ws.max(0) as u64,
            private_bytes: p.private_pages as u64,
            hard_faults: p.hard_faults,
            read_bytes: p.read_bytes.max(0) as u64,
            write_bytes: p.write_bytes.max(0) as u64,
            base_priority: p.base_priority,
            threads,
        });
        if p.next == 0 {
            break;
        }
        off += p.next as usize;
    }
    out
}

/// Full path of a process's program file, found by its id alone (no handle to the process).
pub fn image_path(pid: u32) -> Option<String> {
    #[repr(C)]
    struct Q {
        pid: usize,
        name: UnicodeString,
    }
    if pid == 0 || pid == 4 {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut q = Q { pid: pid as usize, name: UnicodeString { length: 0, maximum_length: (buf.len() * 2) as u16, buffer: buf.as_mut_ptr() } };
    // SAFETY: class 88 takes this struct; the string buffer outlives the call.
    let st = unsafe { NtQuerySystemInformation(88, &mut q as *mut Q as *mut u8, size_of::<Q>() as u32, std::ptr::null_mut()) };
    if st != 0 {
        return None;
    }
    let nt = String::from_utf16_lossy(&buf[..q.name.length as usize / 2]);
    if nt.is_empty() { None } else { Some(nt_to_dos(&nt)) }
}

/// Turns `\Device\HarddiskVolume3\Games\x.exe` into `C:\Games\x.exe`.
pub fn nt_to_dos(nt: &str) -> String {
    static MAP: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    let map = MAP.get_or_init(|| Mutex::new(drive_map()));
    let find = |m: &[(String, String)]| {
        m.iter()
            .find(|(dev, _)| nt.len() > dev.len() && nt.as_bytes()[dev.len()] == b'\\' && nt[..dev.len()].eq_ignore_ascii_case(dev))
            .map(|(dev, dos)| format!("{dos}{}", &nt[dev.len()..]))
    };
    if let Some(r) = nt.strip_prefix(r"\??\") {
        return r.to_string();
    }
    if let Some(r) = nt.strip_prefix(r"\SystemRoot\") {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        return format!(r"{root}\{r}");
    }
    find(&map.lock().unwrap()).unwrap_or_else(|| nt.to_string())
}

fn drive_map() -> Vec<(String, String)> {
    let mut v = Vec::new();
    for c in b'A'..=b'Z' {
        let dos = format!("{}:", c as char);
        let mut buf = [0u16; 512];
        // SAFETY: buffer length is passed in characters.
        let n = unsafe { QueryDosDeviceW(wide(&dos).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n > 0 {
            v.push((from_wide(&buf), dos));
        }
    }
    // Longest first, so HarddiskVolume12 is not taken for HarddiskVolume1.
    v.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
    v
}

/// thread id -> process id for everything running now, and process id -> name.
pub fn thread_owners() -> (HashMap<u32, u32>, HashMap<u32, String>) {
    let mut t = HashMap::new();
    let mut n = HashMap::new();
    for p in processes(true) {
        for th in &p.threads {
            t.insert(th.tid, p.pid);
        }
        n.insert(p.pid, p.name);
    }
    (t, n)
}

/// Per-processor busy counters in 100 ns units.
#[derive(Clone, Copy, Default, Debug)]
pub struct CpuTimes {
    pub idle: i64,
    pub kernel: i64,
    pub user: i64,
    pub dpc: i64,
    pub interrupt: i64,
}

pub fn cpu_times() -> Vec<CpuTimes> {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Raw {
        idle: i64,
        kernel: i64,
        user: i64,
        dpc: i64,
        interrupt: i64,
        count: u32,
    }
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).max(256);
    let mut buf = vec![Raw::default(); n];
    let mut len = 0u32;
    // SAFETY: buffer size passed in bytes.
    let st = unsafe {
        NtQuerySystemInformation(8, buf.as_mut_ptr() as *mut u8, (buf.len() * size_of::<Raw>()) as u32, &mut len)
    };
    if st != 0 {
        return Vec::new();
    }
    buf.truncate(len as usize / size_of::<Raw>());
    buf.iter().map(|r| CpuTimes { idle: r.idle, kernel: r.kernel, user: r.user, dpc: r.dpc, interrupt: r.interrupt }).collect()
}

/// What physical memory is being used for right now, in bytes.
#[derive(Clone, Copy, Default, Debug)]
pub struct MemoryLists {
    pub free: u64,
    pub zeroed: u64,
    pub modified: u64,
    pub standby: u64,
    /// Standby memory Windows keeps at the lowest priorities, the part that is cheapest to drop.
    pub standby_low: u64,
}

pub fn memory_lists() -> Option<MemoryLists> {
    #[repr(C)]
    #[derive(Default)]
    struct Raw {
        zero: usize,
        free: usize,
        modified: usize,
        modified_no_write: usize,
        bad: usize,
        by_priority: [usize; 8],
        repurposed: [usize; 8],
        modified_pagefile: usize,
    }
    let mut r = Raw::default();
    crate::util::set_privilege("SeProfileSingleProcessPrivilege", true);
    // SAFETY: class 80 fills this struct.
    let st = unsafe { NtQuerySystemInformation(80, &mut r as *mut Raw as *mut u8, size_of::<Raw>() as u32, std::ptr::null_mut()) };
    if st != 0 {
        return None;
    }
    let page = 4096u64;
    Some(MemoryLists {
        free: r.free as u64 * page,
        zeroed: r.zero as u64 * page,
        modified: (r.modified + r.modified_no_write) as u64 * page,
        standby: r.by_priority.iter().sum::<usize>() as u64 * page,
        standby_low: r.by_priority[..5].iter().sum::<usize>() as u64 * page,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemoryCommand {
    FlushModified = 3,
    PurgeStandby = 4,
    PurgeLowPriorityStandby = 5,
}

/// Asks Windows to drop cached memory. Needs administrator rights.
pub fn memory_command(cmd: MemoryCommand) -> Result<(), String> {
    if !crate::util::set_privilege("SeProfileSingleProcessPrivilege", true) {
        return Err("administrator rights are needed to empty the memory cache".into());
    }
    let mut v = cmd as u32;
    // SAFETY: class 80 takes one u32 command.
    let st = unsafe { NtSetSystemInformation(80, &mut v as *mut u32 as *mut u8, 4) };
    if st == 0 { Ok(()) } else { Err(format!("Windows refused (status {st:#x})")) }
}

/// Is "Memory integrity" (HVCI) protecting the kernel right now?
pub fn memory_integrity_on() -> Option<bool> {
    let mut v = [8u32, 0u32];
    // SAFETY: class 103 fills {length, options}.
    let st = unsafe { NtQuerySystemInformation(103, v.as_mut_ptr() as *mut u8, 8, std::ptr::null_mut()) };
    (st == 0).then_some(v[1] & 0x400 != 0)
}
