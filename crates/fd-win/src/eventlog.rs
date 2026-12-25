//! Crashes and hardware errors Windows has written down.

use std::ffi::CStr;
use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fd_core::checkup::{LogEntry, Trouble};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::EventLog::*;
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

use crate::disks::Known;
use crate::util::{from_wide, from_wide_ptr, wide};

struct Handle(EVT_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: closes a handle given out by the event log.
        unsafe { EvtClose(self.0) };
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Text(String),
    Number(u64),
    Bytes(Vec<u8>),
    Other,
}

/// One entry of a log.
#[derive(Clone, Debug, Default)]
struct Entry {
    from: String,
    id: u16,
    /// Unix time.
    at: i64,
    data: Vec<Value>,
}

impl Entry {
    fn text(&self, i: usize) -> &str {
        match self.data.get(i) {
            Some(Value::Text(t)) => t.trim(),
            _ => "",
        }
    }
    fn number(&self, i: usize) -> u64 {
        match self.data.get(i) {
            Some(Value::Number(n)) => *n,
            _ => 0,
        }
    }
}

/// Windows counts 100 ns steps since 1601.
fn unix(ticks: u64) -> i64 {
    (ticks / 10_000_000) as i64 - 11_644_473_600
}

/// Copies one value out of a rendered entry.
///
/// # Safety
/// `v` must come from `EvtRender`, whose buffer must still be alive.
unsafe fn value(v: &EVT_VARIANT) -> Value {
    let a = &v.Anonymous;
    // SAFETY: the type says which member is set; pointers lead into the buffer.
    unsafe {
        match v.Type as i32 {
            t if t == EvtVarTypeString => Value::Text(from_wide_ptr(a.StringVal)),
            // The storage drivers write their names in the old way, one byte for each letter.
            t if t == EvtVarTypeAnsiString && !a.AnsiStringVal.is_null() => Value::Text(CStr::from_ptr(a.AnsiStringVal as *const _).to_string_lossy().into_owned()),
            t if t == EvtVarTypeByte => Value::Number(a.ByteVal as u64),
            t if t == EvtVarTypeUInt16 => Value::Number(a.UInt16Val as u64),
            t if t == EvtVarTypeUInt32 || t == EvtVarTypeHexInt32 => Value::Number(a.UInt32Val as u64),
            t if t == EvtVarTypeUInt64 || t == EvtVarTypeHexInt64 => Value::Number(a.UInt64Val),
            t if t == EvtVarTypeFileTime => Value::Number(a.FileTimeVal),
            t if t == EvtVarTypeBinary && !a.BinaryVal.is_null() => Value::Bytes(std::slice::from_raw_parts(a.BinaryVal, v.Count as usize).to_vec()),
            _ => Value::Other,
        }
    }
}

/// Goes through the entries of a log that fit the question, newest first, until `each` has enough.
/// `named` lists the data fields to read. Without names all of them come, in their own order.
fn walk(log: &str, question: &str, named: &[&str], at_once: usize, mut each: impl FnMut(Entry) -> bool) {
    // SAFETY: handles are closed by `Handle`; the render buffer is as large as we say, and the
    // values in it are only read until it is filled again.
    unsafe {
        let q = EvtQuery(0 as _, wide(log).as_ptr(), wide(question).as_ptr(), EvtQueryChannelPath as u32 | EvtQueryReverseDirection as u32);
        if q == 0 as EVT_HANDLE {
            return;
        }
        let q = Handle(q);
        let system = Handle(EvtCreateRenderContext(0, std::ptr::null(), EvtRenderContextSystem as u32));
        let paths: Vec<Vec<u16>> = named.iter().map(|n| wide(format!("Event/EventData/Data[@Name='{n}']"))).collect();
        let list: Vec<*const u16> = paths.iter().map(|p| p.as_ptr()).collect();
        let data = Handle(match list.len() {
            0 => EvtCreateRenderContext(0, std::ptr::null(), EvtRenderContextUser as u32),
            n => EvtCreateRenderContext(n as u32, list.as_ptr(), EvtRenderContextValues as u32),
        });
        let mut buf = vec![0u64; 8192];
        loop {
            let mut ev = [0isize; 64];
            let mut n = 0u32;
            if EvtNext(q.0, at_once.clamp(1, ev.len()) as u32, ev.as_mut_ptr(), 2000, 0, &mut n) == 0 {
                return;
            }
            let batch: Vec<Handle> = ev[..n as usize].iter().map(|e| Handle(*e as EVT_HANDLE)).collect();
            for e in &batch {
                let mut render = |ctx: &Handle| {
                    let (mut used, mut count) = (0u32, 0u32);
                    let ok = EvtRender(ctx.0, e.0, EvtRenderEventValues as u32, (buf.len() * 8) as u32, buf.as_mut_ptr() as *mut _, &mut used, &mut count) != 0;
                    std::slice::from_raw_parts(buf.as_ptr() as *const EVT_VARIANT, if ok { count as usize } else { 0 })
                };
                let s = render(&system);
                let (Some(from), Some(id), Some(time)) = (s.get(EvtSystemProviderName as usize), s.get(EvtSystemEventID as usize), s.get(EvtSystemTimeCreated as usize))
                else {
                    continue;
                };
                let mut entry = Entry { from: from_wide_ptr(from.Anonymous.StringVal), id: id.Anonymous.UInt16Val, at: unix(time.Anonymous.FileTimeVal), data: Vec::new() };
                entry.data = render(&data).iter().map(|v| value(v)).collect();
                if !each(entry) {
                    return;
                }
            }
        }
    }
}

/// Drivers of disk controllers. Windows notes a disk that does not answer under the driver's name.
const CONTROLLERS: [&str; 9] = ["stornvme", "storahci", "iaStorA", "iaStorAC", "iaStorAV", "iaStorAVC", "iaStorVD", "secnvme", "rcraid"];

fn kind(from: &str, id: u16) -> Option<Trouble> {
    Some(match (from.to_ascii_lowercase().as_str(), id) {
        ("microsoft-windows-kernel-power", 41) => Trouble::SuddenStop,
        // 4101 is Windows' own note on a driver of any maker. The drivers of AMD also write entries
        // of their own, at every start and without anything being wrong, so those do not count.
        ("display", 4101) | ("nvlddmkm", 13 | 14 | 153) => Trouble::DisplayReset,
        ("microsoft-windows-whea-logger", 17..=20 | 46 | 47) => Trouble::HardwareError,
        // 51 and 157 also come when someone unplugs a USB stick, so they are looked at separately.
        ("disk", 7 | 11 | 52 | 153) => Trouble::DiskError,
        (d, 11 | 129) if CONTROLLERS.iter().any(|c| c.eq_ignore_ascii_case(d)) => Trouble::DiskError,
        ("microsoft-windows-kernel-processor-power", 37) => Trouble::ProcessorHeldBack,
        _ => return None,
    })
}

/// Everything of interest in the last `days` days. `disks` are the ones in the PC now.
pub fn read(days: u32, disks: &[Known]) -> Vec<LogEntry> {
    let names = ["Microsoft-Windows-Kernel-Power", "Display", "nvlddmkm", "Microsoft-Windows-WHEA-Logger", "disk", "Microsoft-Windows-Kernel-Processor-Power"];
    let who: Vec<String> = names.iter().chain(&CONTROLLERS).map(|n| format!("@Name='{n}'")).collect();
    let recent = format!("TimeCreated[timediff(@SystemTime) <= {}]", days as u64 * 86_400_000);
    let question = format!("*[System[(Provider[{}] or (Provider[@Name='Microsoft-Windows-Kernel-General'] and (EventID=12))) and {recent}]]", who.join(" or "));
    let mut out: Vec<LogEntry> = Vec::new();
    let mut starts: Vec<i64> = Vec::new();
    let mut gone: Vec<(i64, String)> = Vec::new();
    let mut sick: Vec<Entry> = Vec::new();
    walk("System", &question, &[], 64, |e| {
        if e.id == 12 && e.from.eq_ignore_ascii_case("Microsoft-Windows-Kernel-General") {
            starts.push(e.at);
        } else if e.id == 157 && e.from.eq_ignore_ascii_case("disk") {
            gone.push((e.at, e.text(0).to_string()));
        } else if let Some(k) = kind(&e.from, e.id) {
            let mut l = LogEntry { kind: k, at: e.at, code: e.id as u32, ..Default::default() };
            match k {
                Trouble::SuddenStop => {
                    l.code = e.number(0) as u32;
                    l.sleep = e.number(5) != 0;
                    // The moment someone pressed the power button and held it.
                    if e.number(6) != 0 {
                        (l.button, l.exact, l.alive) = (true, true, unix(e.number(6)));
                    }
                }
                // "TDR": the card did not answer, and Windows restarts the driver.
                Trouble::DisplayReset => l.code = (e.id == 4101 || (0..e.data.len()).any(|i| e.text(i).contains("TDR"))) as u32,
                Trouble::DiskError => sick.push(e),
                _ => {}
            }
            out.push(l);
        }
        true
    });
    for t in together(&mut gone) {
        out.push(LogEntry { kind: Trouble::PowerDip, at: t, ..Default::default() });
    }
    if !sick.is_empty() {
        let d = Disks::read(disks, sick.iter().any(|e| e.id == 129));
        for (l, e) in out.iter_mut().filter(|l| l.kind == Trouble::DiskError).zip(&sick) {
            l.disk = d.name(e);
        }
    }
    let stops: Vec<&mut LogEntry> = out.iter_mut().filter(|l| l.kind == Trouble::SuddenStop).collect();
    if !stops.is_empty() {
        date(stops, &starts);
    }
    out
}

/// Finds out when the PC stopped. Windows only notes a stop when it runs again.
fn date(mut stops: Vec<&mut LogEntry>, starts: &[i64]) {
    for s in &mut stops {
        s.at = starts.iter().copied().filter(|t| *t <= s.at && s.at - t < 600).max().unwrap_or(s.at);
    }
    let crashes = crash_times();
    let when: Vec<i64> = stops.iter().map(|s| s.at).collect();
    for (s, alive) in stops.into_iter().zip(last_signs(&when)) {
        settle(s, alive, &crashes);
    }
}

/// Decides between the moments that are known for a stop. `alive` is the last entry in any log.
fn settle(s: &mut LogEntry, alive: i64, crashes: &[(i64, u32)]) {
    // If the PC went on writing after someone pressed the power button, that was not the end.
    if s.button && s.alive < s.at && s.alive >= alive - 120 {
        return;
    }
    (s.button, s.exact, s.alive) = (false, false, alive);
    let mine = crashes.iter().filter(|c| s.code != 0 && c.1 == s.code && c.0 < s.at && c.0 >= alive - 120);
    if let Some(c) = mine.max_by_key(|c| c.0) {
        (s.exact, s.alive) = (true, c.0);
    }
}

/// The last entry in any of the busy logs before each of these moments. 0 = none.
fn last_signs(before: &[i64]) -> Vec<i64> {
    let logs = [
        "System",
        "Application",
        "Security",
        "Microsoft-Windows-Store/Operational",
        "Microsoft-Windows-StateRepository/Operational",
        "Microsoft-Windows-Windows Defender/Operational",
    ];
    let mut out = vec![0i64; before.len()];
    std::thread::scope(|s| {
        // Each log is searched from its end again for every stop, so they go side by side. In a
        // very large log the oldest stops are left to the others.
        let search = |log: &str| {
            let began = Instant::now();
            before.iter().map(|t| if began.elapsed() < Duration::from_secs(3) { last_entry(log, *t) } else { 0 }).collect::<Vec<i64>>()
        };
        let all: Vec<_> = logs.iter().map(|log| s.spawn(move || search(log))).collect();
        for found in all.into_iter().filter_map(|h| h.join().ok()) {
            for (o, t) in out.iter_mut().zip(found) {
                *o = (*o).max(t);
            }
        }
    });
    out
}

fn last_entry(log: &str, before: i64) -> i64 {
    let mut out = 0;
    walk(log, &format!("*[System[TimeCreated[@SystemTime<'{}']]]", stamp(before)), &[], 1, |e| {
        out = e.at;
        false
    });
    out
}

/// A Unix time the way the event log wants it: `2026-12-25T19:21:56Z`.
fn stamp(t: i64) -> String {
    let ticks = (t + 11_644_473_600) as u64 * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut s = SYSTEMTIME::default();
    // SAFETY: converts one structure into another.
    unsafe { FileTimeToSystemTime(&ft, &mut s) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute, s.wSecond)
}

/// When Windows crashed and with which code, from the crash files. Only administrators can read them.
fn crash_times() -> Vec<(i64, u32)> {
    let root = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()));
    let mut files = vec![root.join("MEMORY.DMP")];
    files.extend(std::fs::read_dir(root.join("Minidump")).into_iter().flatten().flatten().map(|e| e.path()));
    let read = |f: &PathBuf| {
        let mut page = [0u8; 4096];
        std::fs::File::open(f).ok()?.read_exact(&mut page).ok()?;
        crash_time(&page)
    };
    files.iter().filter_map(read).collect()
}

/// Reads the first page of a crash file.
fn crash_time(page: &[u8]) -> Option<(i64, u32)> {
    if !page.starts_with(b"PAGEDU64") {
        return None;
    }
    let code = u32::from_le_bytes(page.get(0x38..0x3C)?.try_into().ok()?);
    let ticks = u64::from_le_bytes(page.get(0xFA8..0xFB0)?.try_into().ok()?);
    (ticks > 0).then(|| (unix(ticks), code))
}

/// Finds the disk behind a disk number or a connector. Both can mean another disk after the next
/// start or a change in the PC, so what Windows noted at the time of the error counts first.
#[derive(Default)]
struct Disks<'a> {
    now: &'a [Known],
    /// Disks as they were found: time, number, model, serial number. Newest first.
    found: Vec<(i64, u32, String, String)>,
    /// Requests that ran out of time: time, driver, connector, model, serial number.
    late: Vec<(i64, String, u8, String, String)>,
    /// Name of a controller in the log, such as `\Device\RaidPort1`, and its number.
    ports: Vec<(String, u8)>,
}

impl<'a> Disks<'a> {
    fn read(now: &'a [Known], resets: bool) -> Self {
        let mut d = Disks { now, ..Default::default() };
        walk("Microsoft-Windows-Partition/Diagnostic", "*[System[EventID=1006]]", &["DiskNumber", "Model", "SerialNumber", "Capacity"], 64, |e| {
            // Without a size, the entry says that the disk has gone.
            if e.number(3) > 0 {
                d.found.push((e.at, e.number(0) as u32, e.text(1).into(), e.text(2).into()));
            }
            true
        });
        if resets {
            walk("Microsoft-Windows-Storage-Storport/Operational", "*[System[EventID=500]]", &["MiniportName", "PathID", "ProductId", "SerialNumber"], 64, |e| {
                if !e.text(2).is_empty() {
                    d.late.push((e.at, e.text(0).into(), e.number(1) as u8, e.text(2).into(), e.text(3).into()));
                }
                true
            });
            for n in 0..16u8 {
                let mut to = [0u16; 260];
                // SAFETY: writes into a buffer of the length we pass.
                if unsafe { QueryDosDeviceW(wide(format!("Scsi{n}:")).as_ptr(), to.as_mut_ptr(), to.len() as u32) } != 0 {
                    d.ports.push((from_wide(&to), n));
                }
            }
        }
        d
    }

    fn name(&self, e: &Entry) -> String {
        if e.from.eq_ignore_ascii_case("disk") {
            return harddisk(e.text(0)).map_or(String::new(), |n| self.numbered(e.at, n));
        }
        // The connector is in the raw data behind the usual head of 48 bytes.
        let path = e.data.iter().rev().find_map(|v| if let Value::Bytes(b) = v { b.get(48).copied() } else { None });
        self.connected(e.at, &e.from, e.text(0), path)
    }

    /// The disk that had this number at that time.
    fn numbered(&self, at: i64, n: u32) -> String {
        match self.found.iter().find(|x| x.0 <= at + 5 && x.1 == n) {
            Some(x) => self.label(&x.2, &x.3),
            None => self.now.iter().find(|k| k.number == n).map_or(String::new(), |k| k.fact.label()),
        }
    }

    /// The disk behind a controller that had to be reset.
    fn connected(&self, at: i64, driver: &str, controller: &str, path: Option<u8>) -> String {
        let near = self.late.iter().filter(|x| (x.0 - at).abs() <= 2 && x.1.eq_ignore_ascii_case(driver));
        if let Some(x) = near.min_by_key(|x| (path.is_some_and(|p| p != x.2), (x.0 - at).abs())) {
            return self.label(&x.3, &x.4);
        }
        let Some(port) = self.ports.iter().find(|p| p.0.eq_ignore_ascii_case(controller)) else { return String::new() };
        // Windows' own two drivers have one kind of disk each. If it does not fit, the numbers have changed.
        let fits = |k: &Known| match driver.to_ascii_lowercase().as_str() {
            "stornvme" => k.nvme,
            "storahci" => !k.nvme,
            _ => true,
        };
        let on: Vec<&Known> = self.now.iter().filter(|k| k.port == port.1 && fits(k)).collect();
        let one = on.iter().find(|k| Some(k.path) == path).or(if on.len() == 1 { on.first() } else { None });
        one.map_or(String::new(), |k| k.fact.label())
    }

    /// With its drive letters if the disk is still in the PC.
    fn label(&self, model: &str, serial: &str) -> String {
        self.now.iter().find(|k| !serial.is_empty() && k.serial == serial).map_or(model.to_string(), |k| k.fact.label())
    }
}

/// The number in `\Device\Harddisk2\DR2`.
fn harddisk(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(r"\Device\Harddisk")?;
    rest.split('\\').next()?.parse().ok()
}

/// Moments at which two or more different disks vanished within a few seconds.
fn together(gone: &mut [(i64, String)]) -> Vec<i64> {
    gone.sort();
    let mut out: Vec<i64> = Vec::new();
    for w in gone.windows(2) {
        if w[1].0 - w[0].0 <= 3 && w[0].1 != w[1].1 && out.last().is_none_or(|t| w[1].0 - t > 60) {
            out.push(w[1].0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use fd_core::checkup::DiskFact;

    use super::*;

    #[test]
    fn disks_that_vanish_together() {
        let d = |t: i64, n: &str| (t, n.to_string());
        let mut v = vec![d(100, "a"), d(101, "b"), d(101, "c"), d(500, "usb"), d(900, "usb"), d(5000, "a"), d(5000, "b")];
        assert_eq!(together(&mut v), vec![101, 5000]);
        assert!(together(&mut []).is_empty());
    }

    #[test]
    fn times() {
        assert_eq!(stamp(1_798_226_516), "2026-12-25T19:21:56Z");
        assert_eq!(unix(134_426_031_565_536_822), 1_798_129_556);
        let mut page = vec![0u8; 4096];
        page[..8].copy_from_slice(b"PAGEDU64");
        page[0x38] = 0x16;
        page[0x39] = 0x01;
        page[0xFA8..0xFB0].copy_from_slice(&134_426_031_565_536_822u64.to_le_bytes());
        assert_eq!(crash_time(&page), Some((1_798_129_556, 0x116)));
        assert_eq!(crash_time(&page[..100]), None);
        assert_eq!(crash_time(b"something else"), None);
    }

    #[test]
    fn the_moment_of_a_stop() {
        let at = 10_000;
        let stop = |code: u32, pressed: i64| LogEntry { at, code, alive: pressed, exact: pressed > 0, button: pressed > 0, ..Default::default() };
        let known = |mut s: LogEntry, alive: i64, crashes: &[(i64, u32)]| {
            settle(&mut s, alive, crashes);
            (s.alive, s.exact, s.button)
        };
        // Nothing but the last entry.
        assert_eq!(known(stop(0, 0), 9_000, &[]), (9_000, false, false));
        // The button came after the last entry, or within its two minutes.
        assert_eq!(known(stop(0, 9_500), 9_000, &[]), (9_500, true, true));
        assert_eq!(known(stop(0, 8_950), 9_000, &[]), (8_950, true, true));
        // Someone pressed it hours before, to wake the PC up. It went on running.
        assert_eq!(known(stop(0, 2_000), 9_000, &[]), (9_000, false, false));
        // The crash file of this stop, not that of another code or another time.
        let files = [(2_000, 0x116), (9_100, 0x1a), (9_700, 0x116)];
        assert_eq!(known(stop(0x116, 0), 9_000, &files), (9_700, true, false));
        assert_eq!(known(stop(0xef, 0), 9_000, &files), (9_000, false, false));
        // With an empty log, the crash file nearest to the next start.
        assert_eq!(known(stop(0x116, 0), 0, &files), (9_700, true, false));
    }

    #[test]
    fn what_counts_as_trouble() {
        assert_eq!(kind("Display", 4101), Some(Trouble::DisplayReset));
        assert_eq!(kind("nvlddmkm", 153), Some(Trouble::DisplayReset));
        // AMD's driver talks a lot, also when all is well.
        assert_eq!(kind("amdkmdag", 62464), None);
        assert_eq!(kind("iaStorAC", 129), Some(Trouble::DiskError));
        assert_eq!(kind("storahci", 129), Some(Trouble::DiskError));
        assert_eq!(kind("disk", 129), None);
        assert_eq!(kind("disk", 157), None);
    }

    fn known(name: &str, letter: &str, serial: &str, number: u32, nvme: bool, port: u8, path: u8) -> Known {
        Known { fact: DiskFact { name: name.into(), letters: vec![letter.into()], ..Default::default() }, number, serial: serial.into(), nvme, port, path }
    }
    fn reset(at: i64, driver: &str, controller: &str, path: u8) -> Entry {
        let mut raw = vec![0u8; 64];
        raw[48] = path;
        Entry { from: driver.into(), id: 129, at, data: vec![Value::Text(controller.into()), Value::Bytes(raw)] }
    }
    fn retry(at: i64, n: u32) -> Entry {
        Entry { from: "disk".into(), id: 153, at, data: vec![Value::Text(format!(r"\Device\Harddisk{n}\DR{n}"))] }
    }

    #[test]
    fn the_disk_behind_an_error() {
        let now = [known("Fast", "C:", "s1", 3, true, 3, 0), known("Old", "D:", "s2", 1, false, 0, 3), known("Big", "E:", "s3", 0, false, 0, 2)];
        let mut d = Disks { now: &now, ports: vec![(r"\Device\RaidPort1".into(), 0), (r"\Device\RaidPort2".into(), 3)], ..Default::default() };
        // Without records of that time, today's numbers have to do.
        assert_eq!(d.name(&retry(100, 1)), "Old (D:)");
        assert_eq!(d.name(&reset(100, "storahci", r"\Device\RaidPort1", 2)), "Big (E:)");
        assert_eq!(d.name(&reset(100, "stornvme", r"\Device\RaidPort2", 0)), "Fast (C:)");
        // A connector where nothing is, a controller of another kind, and one that is not there.
        assert_eq!(d.name(&reset(100, "storahci", r"\Device\RaidPort1", 7)), "");
        assert_eq!(d.name(&reset(100, "stornvme", r"\Device\RaidPort1", 2)), "");
        assert_eq!(d.name(&reset(100, "stornvme", r"\Device\RaidPort9", 0)), "");
        // Intel's driver can have both kinds of disks.
        assert_eq!(d.name(&reset(100, "iaStorAC", r"\Device\RaidPort2", 0)), "Fast (C:)");
        // At time 50, number 1 was another disk, which is not in the PC any more.
        d.found = vec![(90, 1, "Old".into(), "s2".into()), (80, 0, "Fast".into(), "s1".into()), (40, 1, "Sold".into(), "s9".into())];
        assert_eq!(d.name(&retry(50, 1)), "Sold");
        assert_eq!(d.name(&retry(85, 0)), "Fast (C:)");
        assert_eq!(d.name(&retry(95, 1)), "Old (D:)");
        // Windows' own record of the late request beats the names of today.
        d.late = vec![(101, "storahci".into(), 3, "Old".into(), "s2".into()), (100, "storahci".into(), 2, "Big".into(), "s3".into()), (100, "stornvme".into(), 0, "Sold".into(), "s8".into())];
        assert_eq!(d.name(&reset(100, "storahci", r"\Device\RaidPort5", 3)), "Old (D:)");
        assert_eq!(d.name(&reset(100, "stornvme", r"\Device\RaidPort2", 0)), "Sold");
        assert_eq!(harddisk(r"\Device\Harddisk12\DR30"), Some(12));
        assert_eq!(harddisk(r"\Device\CdRom0"), None);
    }

    #[test]
    fn texts_of_both_kinds() {
        let mut v = EVT_VARIANT { Type: EvtVarTypeAnsiString as u32, ..Default::default() };
        v.Anonymous.AnsiStringVal = c"CT2000MX500SSD1 ".as_ptr() as *const u8;
        let wide = wide("Disk");
        let mut w = EVT_VARIANT { Type: EvtVarTypeString as u32, ..Default::default() };
        w.Anonymous.StringVal = wide.as_ptr();
        // SAFETY: both point to texts that end with a zero and live until the end of the test.
        let e = Entry { data: unsafe { vec![value(&v), value(&w)] }, ..Default::default() };
        assert_eq!((e.text(0), e.text(1), e.text(2), e.number(0)), ("CT2000MX500SSD1", "Disk", "", 0));
    }

    #[test]
    fn the_log_of_this_pc_can_be_read() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        // Windows runs, so something was written down before this moment, and in the last month.
        let last = last_entry("System", now);
        assert!(last > now - 31 * 86_400 && last <= now, "{last}");
        assert!(last_entry("System", last) <= last);
        assert_eq!(last_entry("No such log", now), 0);
        for l in read(30, &[]).iter().filter(|l| l.kind == Trouble::SuddenStop) {
            assert!(l.alive < l.at && l.at <= now, "{l:?}");
        }
    }
}
