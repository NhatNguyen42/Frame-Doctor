//! Gathers what the check-up needs to know. Only reads.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fd_core::checkup::{Busy, Facts, Startup};
use fd_core::model::SystemInfo;
use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2};
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

use crate::reg::{self, Root};
use crate::util::qpc_freq;
use crate::{names, disks, eventlog, gpus, nt, power};

const GAME_BAR: &str = r"Software\Microsoft\GameBar";
const GAME_DVR: &str = r"Software\Microsoft\Windows\CurrentVersion\GameDVR";

/// Game Mode counts as on unless someone switched it off.
pub fn game_mode() -> bool {
    reg::number(Root::User, GAME_BAR, "AutoGameModeEnabled").unwrap_or(1) != 0
}
pub fn set_game_mode(on: bool) -> Result<(), String> {
    reg::set_number(Root::User, GAME_BAR, "AutoGameModeEnabled", Some(on as u32))
}
/// "Record what happened": the endless recording of the last minutes.
pub fn background_recording() -> bool {
    reg::number(Root::User, GAME_DVR, "HistoricalCaptureEnabled").unwrap_or(0) != 0
}
pub fn set_background_recording(on: bool) -> Result<(), String> {
    reg::set_number(Root::User, GAME_DVR, "HistoricalCaptureEnabled", Some(on as u32))
}

pub fn read(system: &SystemInfo) -> Facts {
    // The slow parts wait for different things, so they run side by side.
    std::thread::scope(|s| {
        let disks = s.spawn(|| {
            let d = disks::drives();
            let k = disks::disks(&d);
            // The log speaks of disk numbers and connectors.
            let log = eventlog::read(30, &k);
            (d, k.into_iter().map(|k| k.fact).collect(), log)
        });
        let busy = s.spawn(|| busy_programs(Duration::from_millis(1500)));
        let mut f = Facts {
            system: system.clone(),
            power: power::read(),
            game_mode: game_mode(),
            background_recording: background_recording(),
            gpu_scheduling: gpus::hardware_scheduling(),
            memory_integrity: nt::memory_integrity_on(),
            // SAFETY: no arguments.
            uptime_hours: unsafe { GetTickCount64() } as f32 / 3_600_000.0,
            restart_waiting: restart_waiting(),
            startup: startup(),
            clock_hz: qpc_freq(),
            wifi: wifi(),
            now: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
            ..Default::default()
        };
        let mut p = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        // SAFETY: fills the structure whose size is set.
        if unsafe { GetPerformanceInfo(&mut p, p.cb) } != 0 {
            let mb = |pages: usize| (pages * (p.PageSize >> 10)) as f32 / 1024.0;
            f.pagefile_mb = mb(p.CommitLimit.saturating_sub(p.PhysicalTotal));
            f.ram_avail_mb = mb(p.PhysicalAvailable);
        }
        (f.drives, f.disks, f.log) = disks.join().unwrap_or_default();
        (f.busy, f.cpu_load) = busy.join().unwrap_or_default();
        f
    })
}

fn restart_waiting() -> bool {
    let base = r"SOFTWARE\Microsoft\Windows\CurrentVersion";
    reg::keys(Root::Machine, &format!(r"{base}\WindowsUpdate\Auto Update")).iter().any(|k| k == "RebootRequired")
        || reg::keys(Root::Machine, &format!(r"{base}\Component Based Servicing")).iter().any(|k| k == "RebootPending")
}

/// Does the way to the internet lead over Wi-Fi? Only looks at the routing table; sends nothing.
fn wifi() -> Option<bool> {
    let mut i = 0u32;
    let mut row = MIB_IF_ROW2::default();
    // SAFETY: writes one number, then fills the row for that number.
    unsafe {
        if GetBestInterface(u32::from_ne_bytes([1, 1, 1, 1]), &mut i) != 0 {
            return None;
        }
        row.InterfaceIndex = i;
        if GetIfEntry2(&mut row) != 0 {
            return None;
        }
    }
    // 71 = Wi-Fi in the official list of interface types.
    Some(row.Type == 71)
}

/// All programs except this one, by how much of the processor they used during `time`.
/// Also returns how busy the processor was as a whole, in percent.
pub fn busy_programs(time: Duration) -> (Vec<Busy>, f32) {
    let me = std::process::id();
    let (a, t) = (nt::processes(false), Instant::now());
    std::thread::sleep(time);
    let (b, dt) = (nt::processes(false), t.elapsed().as_secs_f64());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let mut out: Vec<Busy> = Vec::new();
    let mut load = 0.0;
    for p in b.iter().filter(|p| p.pid != 0 && p.pid != me) {
        let before = a.iter().find(|x| x.pid == p.pid && x.create_time == p.create_time).map_or(p.cpu_time, |x| x.cpu_time);
        let cpu = ((p.cpu_time - before) as f64 / 1e7 / dt / threads * 100.0) as f32;
        load += cpu;
        let ram = p.private_working_set as f32 / 1_048_576.0;
        match out.iter_mut().find(|o| o.exe.eq_ignore_ascii_case(&p.name)) {
            Some(o) => {
                o.cpu += cpu;
                o.ram_mb += ram;
            }
            None => out.push(Busy { exe: p.name.clone(), cpu, ram_mb: ram }),
        }
    }
    out.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    // The ones that may be mentioned.
    names::look_up(out.iter().take(12).map(|b| b.exe.as_str()));
    (out, load.min(100.0))
}

/// Programs that start together with Windows: from the registry and the startup folders.
pub fn startup() -> Vec<Startup> {
    let run = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let run32 = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
    let ok = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
    // An odd first byte means that the player turned it off.
    let on = |root: Root, list: &str, name: &str| reg::raw(root, &format!(r"{ok}\{list}"), name).is_none_or(|(_, b)| b.first().is_none_or(|x| x & 1 == 0));
    let mut out: Vec<Startup> = Vec::new();
    let mut add = |name: String, exe: String, on: bool| {
        if !out.iter().any(|s| s.name == name && s.exe == exe) {
            out.push(Startup { name, exe, on });
        }
    };
    for (root, key, list) in [(Root::User, run, "Run"), (Root::Machine, run, "Run"), (Root::Machine, run32, "Run32")] {
        for n in reg::values(root, key).into_iter().filter(|n| !n.is_empty()) {
            let exe = exe_in(&reg::text(root, key, &n).unwrap_or_default());
            let on = on(root, list, &n);
            add(n, exe, on);
        }
    }
    for (root, var) in [(Root::User, "APPDATA"), (Root::Machine, "ProgramData")] {
        let Ok(base) = std::env::var(var) else { continue };
        let dir = PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().to_string();
            if file.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let on = on(root, "StartupFolder", &file);
            let name = file.rsplit_once('.').map_or(file.as_str(), |x| x.0).to_string();
            add(name, file, on);
        }
    }
    out
}

/// Program file in a command line such as `"C:\Tools\x.exe" --minimized`.
fn exe_in(cmd: &str) -> String {
    let c = cmd.trim();
    let path = if let Some(r) = c.strip_prefix('"') {
        r.split('"').next().unwrap_or("")
    } else {
        // Without quotes, a path may contain spaces; the ending tells where it stops.
        let low = c.to_ascii_lowercase();
        low.find(".exe").map_or(c, |i| c.get(..i + 4).unwrap_or(c))
    };
    path.rsplit(['\\', '/']).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        assert_eq!(exe_in(r#""C:\Program Files\Steam\steam.exe" -silent"#), "steam.exe");
        assert_eq!(exe_in(r"C:\Program Files\Some App\app.EXE /background"), "app.EXE");
        assert_eq!(exe_in("tool.exe"), "tool.exe");
        assert_eq!(exe_in(""), "");
    }
}
