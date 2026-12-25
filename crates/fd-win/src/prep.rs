//! Getting the PC ready for a game, and putting everything back afterwards.
//!
//! Programs are asked to close, never killed, unless the player says so for one program. Every
//! change is written down before the next one is made, so that it can be undone even after a crash.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fd_core::prep::*;
use fd_core::programs::{Closing, Kind, anti_cheat, learn, nice_name, program};
use fd_core::report::Setting;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows_sys::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::SystemInformation::{GetWindowsDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::nt::{self, MemoryCommand, ProcessInfo};
use crate::util::{from_wide, is_elevated, last_error, wide, win_error};
use crate::{facts, gpus, names, pdh, power, windows};

pub fn windows_dir() -> String {
    let mut b = [0u16; 260];
    // SAFETY: the buffer length is passed.
    unsafe { GetWindowsDirectoryW(b.as_mut_ptr(), b.len() as u32) };
    from_wide(&b)
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: closes what was opened for us.
        unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32, rights: u32) -> Option<Handle> {
    // SAFETY: a failed call gives null, which is filtered out.
    let h = unsafe { OpenProcess(rights, 0, pid) };
    (!h.is_null()).then_some(Handle(h))
}

// ----- what is running -----

/// Programs of this user, with what they used during `time`. `skip` are processes to leave out,
/// above all the game.
pub fn running(skip: &[u32], time: Duration) -> Vec<Running> {
    let me = std::process::id();
    // A second copy of this app is never something to close.
    let own = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).unwrap_or_default();
    let query = pdh::Query::new();
    let vram = query.as_ref().and_then(|q| q.add(r"\GPU Process Memory(*)\Dedicated Usage"));
    let (a, t) = (nt::processes(false), Instant::now());
    std::thread::sleep(time);
    let (b, dt) = (nt::processes(false), t.elapsed().as_secs_f64().max(0.001));
    let mut on_card: HashMap<u32, f32> = HashMap::new();
    if let Some(q) = &query {
        q.collect();
        // Some programs reserve far more than there is; Windows counts that as used.
        let most = gpus::largest_memory_mb() as f64 * 1_048_576.0;
        for (name, v) in q.values(vram).into_iter().filter(|x| x.1 < most) {
            // pid_1234_luid_0x00000000_0x0001_phys_0
            if let Some(pid) = name.split('_').nth(1).and_then(|p| p.parse().ok()) {
                *on_card.entry(pid).or_default() += (v / 1_048_576.0) as f32;
            }
        }
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let session = b.iter().find(|p| p.pid == me).map_or(1, |p| p.session);
    let by_pid: HashMap<u32, &ProcessInfo> = b.iter().map(|p| (p.pid, p)).collect();
    let windows = windows::all();

    struct Group<'a> {
        r: Running,
        members: Vec<&'a ProcessInfo>,
    }
    let mut groups: HashMap<String, Group> = HashMap::new();
    for p in b.iter().filter(|p| p.pid > 4 && p.pid != me && p.session == session && !skip.contains(&p.pid)) {
        // The built-in browser of other programs counts as part of them.
        let mut owner = *by_pid.get(&p.pid).unwrap();
        for _ in 0..8 {
            if !owner.name.eq_ignore_ascii_case("msedgewebview2.exe") {
                break;
            }
            match by_pid.get(&owner.parent).filter(|x| x.create_time <= owner.create_time) {
                Some(x) => owner = x,
                None => break,
            }
        }
        if owner.session != session || owner.pid == me || owner.name.eq_ignore_ascii_case(&own) || skip.contains(&owner.pid) {
            continue;
        }
        let key = if program(&owner.name).is_some() { nice_name(&owner.name) } else { nt::image_path(owner.pid).unwrap_or_else(|| owner.name.clone()).to_lowercase() };
        let g = groups.entry(key).or_insert_with(|| Group { r: Running::default(), members: Vec::new() });
        let before = a.iter().find(|x| x.pid == p.pid && x.create_time == p.create_time).map_or(p.cpu_time, |x| x.cpu_time);
        g.r.cpu += ((p.cpu_time - before) as f64 / 1e7 / dt / threads * 100.0) as f32;
        g.r.ram_mb += p.private_working_set as f32 / 1_048_576.0;
        g.r.vram_mb += on_card.get(&p.pid).copied().unwrap_or(0.0);
        g.r.pids.push((p.pid, p.create_time));
        g.members.push(p);
    }
    let mut out: Vec<Running> = groups
        .into_values()
        .map(|mut g| {
            let has_window = |pid: u32| windows.iter().any(|w| w.real && w.pid == pid);
            // The one that started the others, or the one with the window.
            let inside = |pid: u32| g.members.iter().any(|m| m.pid == pid);
            let root = g
                .members
                .iter()
                .min_by_key(|m| (inside(m.parent), !has_window(m.pid), m.name.eq_ignore_ascii_case("msedgewebview2.exe"), m.create_time))
                .unwrap();
            g.r.exe = root.name.clone();
            g.r.path = nt::image_path(root.pid).unwrap_or_default();
            if let Some(n) = names::of_file(&g.r.path) {
                learn(&g.r.exe, &n);
            }
            // The first one is the one to start again later.
            let first = root.pid;
            g.r.pids.sort_by_key(|p| (p.0 != first, p.1));
            g.r.windows = windows.iter().filter(|w| w.real && inside(w.pid)).map(|w| w.title.clone()).collect();
            g.r
        })
        .collect();
    out.sort_by(|a, b| b.ram_mb.total_cmp(&a.ram_mb));
    out
}

/// Those of `pids` that are still there.
fn alive(pids: &[(u32, i64)]) -> Vec<(u32, i64)> {
    let now = nt::processes(false);
    pids.iter().copied().filter(|(pid, at)| now.iter().any(|p| p.pid == *pid && p.create_time == *at)).collect()
}

fn wait_gone(pids: &[(u32, i64)], time: Duration) -> bool {
    let t = Instant::now();
    loop {
        if alive(pids).is_empty() {
            return true;
        }
        if t.elapsed() > time {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ----- closing -----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Closed {
    Gone,
    /// Its window is still open, most likely with a question about unsaved work.
    Asks(String),
    /// It did not react.
    Stays,
}

/// Asks a program to end, step by step more firmly, but always so that it can save its data.
pub fn close(r: &Running) -> Closed {
    let mine = |w: &windows::Window| r.pids.iter().any(|p| p.0 == w.pid);
    if let Some(words) = exit_words(&r.exe)
        && !r.path.is_empty()
        && start(&r.path, words).is_ok()
        && wait_gone(&r.pids, Duration::from_secs(8))
    {
        return Closed::Gone;
    }
    // The same as a click on the X.
    let open: Vec<_> = windows::all().into_iter().filter(|w| w.real && mine(w)).collect();
    for w in &open {
        // SAFETY: a stale window handle makes this fail, nothing else.
        unsafe { PostMessageW(w.handle as HWND, WM_CLOSE, 0, 0) };
    }
    if !open.is_empty() && wait_gone(&r.pids, Duration::from_secs(5)) {
        return Closed::Gone;
    }
    if let Some(w) = windows::all().into_iter().find(|w| w.real && mine(w)) {
        return Closed::Asks(w.title);
    }
    // It lives on next to the clock. Ask the way Windows does before an update: save and end.
    let hidden: Vec<_> = windows::all().into_iter().filter(|w| mine(w)).collect();
    let mut agreed = false;
    for w in &hidden {
        let mut answer = 0usize;
        // SAFETY: waits two seconds at most; the answer is one number.
        let ok = unsafe {
            SendMessageTimeoutW(w.handle as HWND, WM_QUERYENDSESSION, 0, ENDSESSION_CLOSEAPP as isize, SMTO_ABORTIFHUNG | SMTO_BLOCK, 2000, &mut answer)
        };
        if ok != 0 && answer == 0 {
            return Closed::Stays;
        }
        agreed |= ok != 0;
    }
    if agreed {
        for w in &hidden {
            // SAFETY: as above.
            unsafe { SendMessageTimeoutW(w.handle as HWND, WM_ENDSESSION, 1, ENDSESSION_CLOSEAPP as isize, SMTO_ABORTIFHUNG | SMTO_BLOCK, 2000, std::ptr::null_mut()) };
        }
        if wait_gone(&r.pids, Duration::from_secs(5)) {
            return Closed::Gone;
        }
    }
    Closed::Stays
}

/// Ends a program at once. What it had not saved is lost, so only after the player said yes.
pub fn end_now(r: &Running) -> Result<(), String> {
    let mut problem = None;
    for (pid, _) in alive(&r.pids) {
        // SAFETY: the process was just checked to be the one that was meant.
        match open(pid, PROCESS_TERMINATE) {
            Some(h) if unsafe { TerminateProcess(h.0, 1) } != 0 => {}
            _ => problem = Some(last_error()),
        }
    }
    if wait_gone(&r.pids, Duration::from_secs(3)) { Ok(()) } else { Err(problem.unwrap_or("it is still running".into())) }
}

// ----- starting again -----

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(h: HANDLE, class: i32, info: *mut u8, len: u32, ret: *mut u32) -> i32;
}

fn command_line(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u64; 9000];
    let mut n = 0u32;
    // SAFETY: class 60 writes a counted string (length in bytes, pointer at offset 8) followed by its
    // text into the buffer, whose size is given.
    unsafe {
        if NtQueryInformationProcess(h.0, 60, buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32, &mut n) != 0 {
            return None;
        }
        let len = (buf[0] & 0xffff) as usize / 2;
        let text = buf[1] as *const u16;
        (!text.is_null()).then(|| String::from_utf16_lossy(std::slice::from_raw_parts(text, len)))
    }
}

/// How to bring a program back later. Has to be asked while it is still running.
fn reopen_info(r: &Running) -> Reopen {
    let mut out = Reopen { exe: r.exe.clone(), path: r.path.clone(), ..Default::default() };
    let Some((pid, _)) = r.pids.first() else { return out };
    out.args = command_line(*pid).map(|c| split_command(&c).1.to_string()).unwrap_or_default();
    if let Some(h) = open(*pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        // SAFETY: the length is passed in characters.
        if unsafe { GetApplicationUserModelId(h.0, &mut n, buf.as_mut_ptr()) } == 0 {
            out.store = from_wide(&buf);
        }
    }
    out
}

/// Starts a program with the player's normal rights, even when this app has more.
pub fn start(path: &str, args: &str) -> Result<(), String> {
    let mut line = wide(format!("\"{path}\" {args}"));
    let dir = wide(Path::new(path).parent().unwrap_or(Path::new("C:\\")).as_os_str());
    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    let token = is_elevated().then(shell_token).flatten();
    // SAFETY: the strings are terminated and outlive the call; the handles are closed below.
    let ok = unsafe {
        match &token {
            Some(t) => CreateProcessWithTokenW(t.0, LOGON_WITH_PROFILE, std::ptr::null(), line.as_mut_ptr(), CREATE_UNICODE_ENVIRONMENT, std::ptr::null(), dir.as_ptr(), &si, &mut pi),
            None => CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, 0, std::ptr::null(), dir.as_ptr(), &si, &mut pi),
        }
    };
    if ok == 0 {
        return Err(last_error());
    }
    drop((Handle(pi.hProcess), Handle(pi.hThread)));
    Ok(())
}

/// The rights of the Windows desktop, which always runs as the normal user.
fn shell_token() -> Option<Handle> {
    // SAFETY: plain token duplication; every handle ends up in a `Handle`.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let p = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut t: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(p.0, TOKEN_DUPLICATE, &mut t) == 0 {
            return None;
        }
        let t = Handle(t);
        let mut d: HANDLE = std::ptr::null_mut();
        let rights = TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
        (DuplicateTokenEx(t.0, rights, std::ptr::null(), SecurityImpersonation, TokenPrimary, &mut d) != 0).then(|| Handle(d))
    }
}

pub fn reopen(r: &Reopen) -> Result<(), String> {
    if r.store.is_empty() {
        return start(&r.path, &r.args);
    }
    start(&format!(r"{}\explorer.exe", windows_dir()), &format!(r"shell:AppsFolder\{}", r.store))
}

// ----- slowing down -----

fn eco(h: &Handle, on: bool) {
    let flag = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    // With an empty mask Windows decides by itself again.
    let s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: if on { flag } else { 0 }, StateMask: if on { flag } else { 0 } };
    // SAFETY: passes the structure with its size.
    unsafe { SetProcessInformation(h.0, ProcessPowerThrottling, &s as *const _ as *const _, size_of_val(&s) as u32) };
}

/// Lets a program run only on what others leave over.
pub fn slow(r: &Running) -> Vec<Slowed> {
    let mut out = Vec::new();
    for (pid, created) in alive(&r.pids) {
        let Some(h) = open(pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION) else { continue };
        // SAFETY: reads and sets one number of a process we may change.
        unsafe {
            let priority = GetPriorityClass(h.0);
            if priority == 0 || priority == IDLE_PRIORITY_CLASS || SetPriorityClass(h.0, IDLE_PRIORITY_CLASS) == 0 {
                continue;
            }
            eco(&h, true);
            out.push(Slowed { exe: r.exe.clone(), pid, created, priority });
        }
    }
    out
}

pub fn back_to_speed(list: &[Slowed]) {
    let ids: Vec<(u32, i64)> = list.iter().map(|s| (s.pid, s.created)).collect();
    let there = alive(&ids);
    for s in list.iter().filter(|s| there.contains(&(s.pid, s.created))) {
        if let Some(h) = open(s.pid, PROCESS_SET_INFORMATION) {
            // SAFETY: as above.
            unsafe { SetPriorityClass(h.0, s.priority) };
            eco(&h, false);
        }
    }
}

// ----- memory -----

/// RAM that programs could get at once, and all there is, in MB.
pub fn memory_mb() -> (f32, f32) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: fills the structure whose size is set.
    unsafe { GlobalMemoryStatusEx(&mut m) };
    (m.ullAvailPhys as f32 / 1_048_576.0, m.ullTotalPhys as f32 / 1_048_576.0)
}

pub fn free_mb() -> f32 {
    memory_mb().0
}

/// Makes programs in the background hand back memory they are not using right now. They fetch it
/// again when they need it. Returns the free RAM before and after, in MB.
pub fn free_ram(skip: &[u32], cache: bool) -> (f32, f32) {
    let before = free_mb();
    let me = std::process::id();
    let all = nt::processes(false);
    let session = all.iter().find(|p| p.pid == me).map_or(1, |p| p.session);
    for p in all.iter().filter(|p| p.pid > 4 && p.session == session && !skip.contains(&p.pid)) {
        let hands_off = anti_cheat(&p.name).is_some() || program(&p.name).is_some_and(|k| matches!(k.kind, Kind::Security | Kind::AntiCheat | Kind::Windows));
        if hands_off || p.working_set < 20 << 20 {
            continue;
        }
        if let Some(h) = open(p.pid, PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION) {
            // SAFETY: asks Windows to shrink the process's share of RAM; its data stays intact.
            unsafe { EmptyWorkingSet(h.0) };
        }
    }
    // Write changed data to disk, so that its memory counts as free.
    let _ = nt::memory_command(MemoryCommand::FlushModified);
    if cache {
        let _ = nt::memory_command(MemoryCommand::PurgeStandby);
    }
    std::thread::sleep(Duration::from_millis(400));
    (before, free_mb())
}

// ----- Windows services -----

struct Service(SC_HANDLE);
impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: closes what was opened for us.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn service(name: &str, rights: u32) -> Result<Service, String> {
    // SAFETY: both handles are owned by `Service`.
    unsafe {
        let m = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if m.is_null() {
            return Err(last_error());
        }
        let m = Service(m);
        let s = OpenServiceW(m.0, wide(name).as_ptr(), rights);
        if s.is_null() { Err(last_error()) } else { Ok(Service(s)) }
    }
}

pub fn service_runs(name: &str) -> bool {
    let Ok(s) = service(name, SERVICE_QUERY_STATUS) else { return false };
    let mut st = SERVICE_STATUS::default();
    // SAFETY: fills the structure.
    unsafe { QueryServiceStatus(s.0, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING }
}

fn stop_service(name: &str) -> Result<(), String> {
    let s = service(name, SERVICE_STOP)?;
    let mut st = SERVICE_STATUS::default();
    // SAFETY: fills the structure.
    if unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) } != 0 { Ok(()) } else { Err(last_error()) }
}

fn start_service(name: &str) -> Result<(), String> {
    let s = service(name, SERVICE_START)?;
    // SAFETY: no arguments for the service.
    if unsafe { StartServiceW(s.0, 0, std::ptr::null()) } != 0 {
        return Ok(());
    }
    // SAFETY: reads the error of the call above.
    match unsafe { GetLastError() } {
        ERROR_SERVICE_ALREADY_RUNNING => Ok(()),
        e => Err(win_error(e)),
    }
}

// ----- one session -----

/// File names of everything that runs, in lower case.
fn names() -> HashSet<String> {
    nt::processes(false).into_iter().map(|p| p.name.to_ascii_lowercase()).collect()
}

/// What was changed for the game, kept in a file until it is undone.
pub struct Session {
    file: PathBuf,
    pub changes: Changes,
}

impl Session {
    /// Also finds what an earlier run could not put back.
    pub fn open(folder: &Path) -> Session {
        let file = folder.join("session.json");
        let changes = std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut s = Session { file, changes };
        if !s.changes.is_empty() {
            s.settle();
        }
        s
    }

    /// Drops what is back to normal without our doing, as after a restart of the PC.
    fn settle(&mut self) {
        let c = &mut self.changes;
        let ids: Vec<(u32, i64)> = c.slowed.iter().map(|s| (s.pid, s.created)).collect();
        let there = alive(&ids);
        c.slowed.retain(|s| there.contains(&(s.pid, s.created)));
        let there = names();
        c.closed.retain(|x| !there.contains(&x.exe.to_ascii_lowercase()));
        c.services.retain(|s| !service_runs(s));
        if c.plan.as_deref().and_then(power::from_text).is_some_and(|p| power::active().is_some_and(|a| power::to_text(&a) == power::to_text(&p))) {
            c.plan = None;
        }
        self.save();
    }

    /// The PC is being shut down: takes back what would still be there the next time.
    pub fn undo_lasting(&mut self) {
        if let Some(g) = self.changes.plan.as_deref().and_then(power::from_text)
            && power::set_active(&g).is_ok()
        {
            self.changes.plan = None;
            self.save();
        }
    }

    fn save(&mut self) {
        if self.changes.is_empty() {
            let _ = std::fs::remove_file(&self.file);
            self.changes.since = 0;
            return;
        }
        if self.changes.since == 0 {
            self.changes.since = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        }
        if let Some(d) = self.file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        // Write next to it first: a crash in between must not leave half a file.
        let new = self.file.with_extension("new");
        if std::fs::write(&new, serde_json::to_string_pretty(&self.changes).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&new, &self.file);
        }
    }

    pub fn close(&mut self, r: &Running) -> Closed {
        let info = reopen_info(r);
        let c = close(r);
        if c == Closed::Gone {
            self.closed(info);
        }
        c
    }

    pub fn end_now(&mut self, r: &Running) -> Result<(), String> {
        let info = reopen_info(r);
        end_now(r)?;
        self.closed(info);
        Ok(())
    }

    fn closed(&mut self, info: Reopen) {
        if !self.changes.closed.iter().any(|c| c.path == info.path && c.store == info.store) {
            self.changes.closed.push(info);
        }
        self.save();
    }

    /// Returns how many of its processes are slowed down now, with those that were already.
    pub fn slow(&mut self, r: &Running) -> usize {
        let before = r.pids.iter().filter(|p| self.changes.slowed.iter().any(|s| (s.pid, s.created) == **p)).count();
        let s = slow(r);
        let n = before + s.len();
        self.changes.slowed.extend(s);
        self.save();
        n
    }

    /// Switches to the fastest power plan. `Ok(false)` if there is nothing faster.
    pub fn fast_plan(&mut self) -> Result<bool, String> {
        let (Some(now), Some(fast)) = (power::active(), power::fast_plan()) else { return Ok(false) };
        power::set_active(&fast)?;
        self.changes.plan.get_or_insert(power::to_text(&now));
        self.save();
        Ok(true)
    }

    /// Lets Windows' own background work rest. Returns the labels of what was paused.
    pub fn pause_services(&mut self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for (name, label) in SERVICES {
            if service_runs(name) && stop_service(name).is_ok() {
                self.changes.services.push(name.into());
                self.save();
                out.push(label);
            }
        }
        out
    }

    /// Puts everything back. Returns what did not work.
    pub fn undo(&mut self, reopen_programs: bool) -> Vec<String> {
        let mut problems = Vec::new();
        for s in std::mem::take(&mut self.changes.services) {
            if let Err(e) = start_service(&s) {
                problems.push(format!("The Windows service {s} did not start: {e}"));
            }
        }
        if let Some(g) = self.changes.plan.take().and_then(|p| power::from_text(&p))
            && let Err(e) = power::set_active(&g)
        {
            problems.push(format!("The power plan could not be changed back: {e}"));
        }
        back_to_speed(&std::mem::take(&mut self.changes.slowed));
        self.save();
        let closed = std::mem::take(&mut self.changes.closed);
        let there = if closed.is_empty() { Default::default() } else { names() };
        for c in closed {
            // The player may have opened it again already.
            if reopen_programs
                && !there.contains(&c.exe.to_ascii_lowercase())
                && let Err(e) = reopen(&c)
            {
                problems.push(format!("{} did not start: {e}", nice_name(&c.exe)));
            }
        }
        self.save();
        problems
    }
}

// ----- single settings from the check-up -----

/// Changes one setting for good and tells what it was before.
pub fn change(setting: Setting) -> Result<Before, String> {
    let value = match setting {
        Setting::GameMode => {
            let b = facts::game_mode();
            facts::set_game_mode(true)?;
            b.to_string()
        }
        Setting::BackgroundRecording => {
            let b = facts::background_recording();
            facts::set_background_recording(false)?;
            b.to_string()
        }
        Setting::BalancedPlan => {
            let b = power::active().ok_or("the active power plan is unknown")?;
            power::set_active(&power::BALANCED)?;
            power::to_text(&b)
        }
        Setting::FullSpeed => {
            let g = power::active().ok_or("the active power plan is unknown")?;
            let b = power::max_state(&g);
            power::set_max_state(&g, 100)?;
            format!("{} {b}", power::to_text(&g))
        }
    };
    Ok(Before { setting, value })
}

pub fn change_back(b: &Before) -> Result<(), String> {
    let on = b.value == "true";
    match b.setting {
        Setting::GameMode => facts::set_game_mode(on),
        Setting::BackgroundRecording => facts::set_background_recording(on),
        Setting::BalancedPlan => power::set_active(&power::from_text(&b.value).ok_or("the old power plan is unknown")?),
        Setting::FullSpeed => {
            let (g, v) = b.value.split_once(' ').ok_or("the old value is unknown")?;
            power::set_max_state(&power::from_text(g).ok_or("the old power plan is unknown")?, v.parse().unwrap_or(100))
        }
    }
}

/// Programs worth a line on the preparation page, the ones to close first.
pub fn candidates(skip: &[u32]) -> Vec<Running> {
    let w = windows_dir();
    let mut v = running(skip, Duration::from_millis(1000));
    v.retain(|r| r.closing(&w) != Closing::Never && (r.matters() || !r.windows.is_empty()));
    v.sort_by(|a, b| {
        let rank = |r: &Running| match r.advice(&w) {
            Choice::Close => 0,
            Choice::Slow => 1,
            Choice::Keep => 2,
        };
        rank(a).cmp(&rank(b)).then(b.ram_mb.total_cmp(&a.ram_mb))
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_and_leaves_windows_alone() {
        let w = windows_dir();
        let v = running(&[], Duration::from_millis(50));
        assert!(!v.is_empty());
        for r in &v {
            assert!(!r.pids.is_empty() && !r.exe.is_empty());
            assert!(!r.pids.iter().any(|p| p.0 == std::process::id()));
        }
        for r in candidates(&[]) {
            assert!(!r.path.to_ascii_lowercase().starts_with(&format!(r"{}\system32\", w.to_ascii_lowercase())), "{r:?}");
            assert!(!["dwm.exe", "explorer.exe", "csrss.exe"].contains(&r.exe.to_ascii_lowercase().as_str()), "{r:?}");
        }
    }

    #[test]
    fn my_own_command_line() {
        let c = command_line(std::process::id()).unwrap();
        assert!(split_command(&c).0.to_ascii_lowercase().ends_with(".exe"), "{c}");
        assert!(free_mb() > 10.0);
    }

    #[test]
    fn a_session_survives_a_restart_of_the_app() {
        let dir = std::env::temp_dir().join(format!("fd-session-{}", std::process::id()));
        let mut s = Session::open(&dir);
        assert!(s.changes.is_empty());
        s.closed(Reopen { exe: "x.exe".into(), path: "C:\\x.exe".into(), ..Default::default() });
        s.closed(Reopen { exe: "x.exe".into(), path: "C:\\x.exe".into(), ..Default::default() });
        let mut again = Session::open(&dir);
        assert_eq!(again.changes.closed.len(), 1);
        assert!(again.changes.since > 1_700_000_000);
        assert!(again.undo(false).is_empty());
        assert!(Session::open(&dir).changes.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preparing_twice_changes_nothing_twice() {
        let dir = std::env::temp_dir().join(format!("fd-twice-{}", std::process::id()));
        let mut child = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let created = nt::processes(false).into_iter().find(|p| p.pid == child.id()).unwrap().create_time;
        let r = Running { exe: "PING.EXE".into(), pids: vec![(child.id(), created)], ..Default::default() };
        let class = || {
            let h = open(child.id(), PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
            // SAFETY: reads one number.
            unsafe { GetPriorityClass(h.0) }
        };
        let normal = class();
        let mut s = Session::open(&dir);
        assert_eq!((s.slow(&r), s.slow(&r)), (1, 1));
        assert_eq!(s.changes.slowed.len(), 1);
        assert_eq!(class(), IDLE_PRIORITY_CLASS);
        assert!(s.undo(true).is_empty());
        assert_eq!(class(), normal);
        // Something that runs again by now is not opened a second time: this path would fail.
        s.closed(Reopen { exe: "ping.exe".into(), path: "C:\\nowhere\\ping.exe".into(), ..Default::default() });
        assert!(s.undo(true).is_empty());
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
