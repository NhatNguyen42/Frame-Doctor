//! Crashes and hardware errors Windows has written down.

use fd_core::checkup::{LogFact, Trouble};
use windows_sys::Win32::System::EventLog::*;

use crate::util::{from_wide_ptr, wide};

struct Handle(EVT_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: closes a handle given out by the event log.
        unsafe { EvtClose(self.0) };
    }
}

fn kind(provider: &str, id: u16) -> Option<Trouble> {
    Some(match (provider.to_ascii_lowercase().as_str(), id) {
        ("microsoft-windows-kernel-power", 41) => Trouble::SuddenStop,
        ("display", 4101) | ("nvlddmkm", 13 | 14 | 153) | ("amdkmdag" | "amdwddmg", _) => Trouble::DisplayReset,
        ("microsoft-windows-whea-logger", 17..=20 | 46 | 47) => Trouble::HardwareError,
        // 51 and 157 also come when someone unplugs a USB stick, so they are looked at separately.
        ("disk", 7 | 11 | 52 | 153) | ("stornvme" | "storahci" | "iastora" | "iastoravd", 11 | 129) => Trouble::DiskError,
        ("microsoft-windows-kernel-processor-power", 37) => Trouble::ProcessorHeldBack,
        _ => return None,
    })
}

/// Everything of interest in the last `days` days.
pub fn read(days: u32) -> Vec<LogFact> {
    let mut out: Vec<LogFact> = Vec::new();
    let names = [
        "Microsoft-Windows-Kernel-Power",
        "Display",
        "nvlddmkm",
        "amdkmdag",
        "amdwddmg",
        "Microsoft-Windows-WHEA-Logger",
        "disk",
        "stornvme",
        "storahci",
        "iaStorA",
        "iaStorAVD",
        "Microsoft-Windows-Kernel-Processor-Power",
    ];
    let who: Vec<String> = names.iter().map(|n| format!("@Name='{n}'")).collect();
    let query = format!("*[System[Provider[{}] and TimeCreated[timediff(@SystemTime) <= {}]]]", who.join(" or "), days as u64 * 86_400_000);
    // SAFETY: handles are closed by `Handle`; the render buffer is as large as we say, and the
    // values in it are only read while it is alive.
    unsafe {
        let q = EvtQuery(0 as _, wide("System").as_ptr(), wide(&query).as_ptr(), EvtQueryChannelPath as u32 | EvtQueryReverseDirection as u32);
        if q == 0 as EVT_HANDLE {
            return out;
        }
        let q = Handle(q);
        let ctx = Handle(EvtCreateRenderContext(0, std::ptr::null(), EvtRenderContextSystem as u32));
        let data = Handle(EvtCreateRenderContext(0, std::ptr::null(), EvtRenderContextUser as u32));
        let mut buf = vec![0u64; 8192];
        let mut gone: Vec<(i64, String)> = Vec::new();
        loop {
            let mut ev = [0isize; 64];
            let mut n = 0u32;
            if EvtNext(q.0, ev.len() as u32, ev.as_mut_ptr(), 2000, 0, &mut n) == 0 {
                break;
            }
            for e in &ev[..n as usize] {
                let e = Handle(*e as EVT_HANDLE);
                let (mut used, mut count) = (0u32, 0u32);
                if EvtRender(ctx.0, e.0, EvtRenderEventValues as u32, (buf.len() * 8) as u32, buf.as_mut_ptr() as *mut _, &mut used, &mut count) == 0 {
                    continue;
                }
                let v = std::slice::from_raw_parts(buf.as_ptr() as *const EVT_VARIANT, count as usize);
                let (Some(name), Some(id), Some(time)) = (v.get(EvtSystemProviderName as usize), v.get(EvtSystemEventID as usize), v.get(EvtSystemTimeCreated as usize))
                else {
                    continue;
                };
                let (name, id) = (from_wide_ptr(name.Anonymous.StringVal), id.Anonymous.UInt16Val);
                // File times count 100 ns steps since 1601.
                let at = (time.Anonymous.FileTimeVal / 10_000_000) as i64 - 11_644_473_600;
                let mut first = || {
                    let ok = EvtRender(data.0, e.0, EvtRenderEventValues as u32, (buf.len() * 8) as u32, buf.as_mut_ptr() as *mut _, &mut used, &mut count) != 0;
                    (ok && count > 0).then(|| *(buf.as_ptr() as *const EVT_VARIANT))
                };
                if name.eq_ignore_ascii_case("disk") && id == 157 {
                    if let Some(v) = first().filter(|v| v.Type == EvtVarTypeString as u32) {
                        gone.push((at, from_wide_ptr(v.Anonymous.StringVal)));
                    }
                    continue;
                }
                let Some(k) = kind(&name, id) else { continue };
                let code = if k == Trouble::SuddenStop { first().map_or(0, |v| v.Anonymous.UInt32Val) } else { 0 };
                note(&mut out, k, at, (k == Trouble::SuddenStop).then_some(code));
            }
        }
        for t in together(&mut gone) {
            note(&mut out, Trouble::PowerDip, t, None);
        }
    }
    out
}

fn note(out: &mut Vec<LogFact>, kind: Trouble, at: i64, code: Option<u32>) {
    let i = out.iter().position(|l| l.kind == kind).unwrap_or_else(|| {
        out.push(LogFact { kind, count: 0, last: at, codes: Vec::new() });
        out.len() - 1
    });
    let l = &mut out[i];
    l.count += 1;
    l.last = l.last.max(at);
    if let Some(c) = code {
        match l.codes.iter_mut().find(|x| x.0 == c) {
            Some(x) => x.1 += 1,
            None => l.codes.push((c, 1)),
        }
    }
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
    use super::*;

    #[test]
    fn disks_that_vanish_together() {
        let d = |t: i64, n: &str| (t, n.to_string());
        let mut v = vec![d(100, "a"), d(101, "b"), d(101, "c"), d(500, "usb"), d(900, "usb"), d(5000, "a"), d(5000, "b")];
        assert_eq!(together(&mut v), vec![101, 5000]);
        assert!(together(&mut []).is_empty());
    }
}
