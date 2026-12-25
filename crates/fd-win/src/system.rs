//! What this PC is made of: processor, memory, graphics cards, screens, Windows.

use std::path::Path;

use fd_core::model::{DisplayInfo, GpuInfo, SystemInfo};
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumePathNameW, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::SystemInformation::*;

use crate::gpus::Cards;
use crate::reg::{self, Root};
use crate::smbios;
use crate::util::{from_wide, wide, windows_build};

const DISPLAY_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// Everything that stays the same while a game runs. Takes a moment.
pub fn read() -> SystemInfo {
    let cards = Cards::find();
    let mut s = SystemInfo::default();
    let cpu = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    s.cpu = reg::text(Root::Machine, cpu, "ProcessorNameString").unwrap_or_default().trim().to_string();
    s.base_mhz = reg::number(Root::Machine, cpu, "~MHz").unwrap_or(0) as f32;
    (s.cores, s.threads) = cores();

    let fw = smbios::read();
    let mut kb = 0u64;
    // SAFETY: writes one number.
    if unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) } != 0 {
        s.ram_gb = kb as f32 / 1_048_576.0;
    } else {
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: fills the structure whose size is set.
        unsafe { GlobalMemoryStatusEx(&mut m) };
        s.ram_gb = m.ullTotalPhys as f32 / (1u64 << 30) as f32;
    }
    s.ram_sticks = fw.sticks.len() as u32;
    s.ram_channels = fw.channels();
    // Mixed sticks all run at the speed of the slowest.
    s.ram_mhz = fw.sticks.iter().map(|x| x.mhz).min().unwrap_or(0) as f32;
    s.ram_rated_mhz = fw.sticks.iter().map(|x| x.rated).min().unwrap_or(0) as f32;
    s.ram_type = fw.sticks.first().map(|x| x.kind.clone()).unwrap_or_default();
    s.board = fw.board.clone();
    s.bios = [fw.bios.as_str(), fw.bios_date.as_str()].iter().filter(|x| !x.is_empty()).copied().collect::<Vec<_>>().join(", ");
    s.laptop = fw.laptop;

    s.build = windows_build();
    s.windows = windows_name(s.build);
    s.gpus = cards.cards.iter().map(|c| c.info.clone()).collect();
    for g in &mut s.gpus {
        add_driver(g);
    }
    s.displays = displays(&cards);
    s
}

fn windows_name(build: u32) -> String {
    let cv = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let get = |n: &str| reg::text(Root::Machine, cv, n).unwrap_or_default();
    // Windows 11 still calls itself Windows 10 here.
    let mut name = get("ProductName");
    if build >= 22000 {
        name = name.replace("Windows 10", "Windows 11");
    }
    let ubr = reg::number(Root::Machine, cv, "UBR").map_or(String::new(), |u| format!(".{u}"));
    format!("{name} {} (build {build}{ubr})", get("DisplayVersion")).replace("  ", " ")
}

/// Physical cores and hardware threads.
fn cores() -> (u32, u32) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as u32;
    let mut len = 0u32;
    // SAFETY: asks for the size, then walks the records Windows wrote; each one carries its length.
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len);
        let mut buf = vec![0u64; len as usize / 8 + 1];
        if GetLogicalProcessorInformationEx(RelationProcessorCore, buf.as_mut_ptr() as *mut _, &mut len) == 0 {
            return (threads, threads);
        }
        let (mut at, mut n) = (0usize, 0u32);
        while at + 8 <= len as usize {
            let r = (buf.as_ptr() as *const u8).add(at) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
            let size = (*r).Size as usize;
            if size == 0 {
                break;
            }
            n += 1;
            at += size;
        }
        (n.max(1), threads)
    }
}

/// Driver version and date from the registry, in the form its maker uses.
fn add_driver(g: &mut GpuInfo) {
    for k in reg::keys(Root::Machine, DISPLAY_CLASS) {
        let path = format!(r"{DISPLAY_CLASS}\{k}");
        let get = |n: &str| reg::text(Root::Machine, &path, n);
        if get("DriverDesc").is_none_or(|d| d != g.name) {
            continue;
        }
        let v = get("DriverVersion").unwrap_or_default();
        g.driver = match g.vendor.as_str() {
            "NVIDIA" => nvidia_version(&v),
            "AMD" => get("RadeonSoftwareVersion").filter(|x| !x.is_empty()).unwrap_or(v),
            _ => v,
        };
        g.driver_date = get("DriverDate").map(|d| iso_date(&d)).unwrap_or_default();
        return;
    }
}

/// "32.0.15.9186" means 591.86.
fn nvidia_version(v: &str) -> String {
    let d: String = v.chars().filter(char::is_ascii_digit).collect();
    if d.len() < 5 { v.to_string() } else { format!("{}.{}", &d[d.len() - 5..d.len() - 2], &d[d.len() - 2..]) }
}

/// "11-20-2026" (month first) becomes "2026-11-20".
fn iso_date(d: &str) -> String {
    let p: Vec<&str> = d.split(['-', '/']).collect();
    if p.len() == 3 && p[2].len() == 4 { format!("{}-{:0>2}-{:0>2}", p[2], p[0], p[1]) } else { String::new() }
}

/// All screens in use.
pub fn displays(cards: &Cards) -> Vec<DisplayInfo> {
    let mut out = Vec::new();
    let (mut np, mut nm) = (0u32, 0u32);
    // SAFETY: standard display configuration queries with the sizes Windows asked for.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()) != 0 {
            return out;
        }
        for p in &paths[..np as usize] {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            let mut dst = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            dst.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            };
            DisplayConfigGetDeviceInfo(&mut src.header);
            DisplayConfigGetDeviceInfo(&mut dst.header);
            let id = from_wide(&src.viewGdiDeviceName);
            let mut now = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            if EnumDisplaySettingsW(wide(&id).as_ptr(), ENUM_CURRENT_SETTINGS, &mut now) == 0 {
                continue;
            }
            let rate = p.targetInfo.refreshRate;
            let hz = if rate.Denominator > 0 { rate.Numerator as f32 / rate.Denominator as f32 } else { now.dmDisplayFrequency as f32 };
            let mut max = hz;
            let mut i = 0;
            loop {
                let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
                if EnumDisplaySettingsW(wide(&id).as_ptr(), i, &mut m) == 0 {
                    break;
                }
                i += 1;
                if m.dmPelsWidth == now.dmPelsWidth && m.dmPelsHeight == now.dmPelsHeight {
                    max = max.max(m.dmDisplayFrequency as f32);
                }
            }
            // Rates such as 59.94 are listed as 59 or 60; that is not a faster mode.
            if max < hz + 1.5 {
                max = hz;
            }
            let pos = now.Anonymous1.Anonymous2.dmPosition;
            let a = p.sourceInfo.adapterId;
            out.push(DisplayInfo {
                name: from_wide(&dst.monitorFriendlyDeviceName),
                width: now.dmPelsWidth,
                height: now.dmPelsHeight,
                hz,
                max_hz: max,
                primary: pos.x == 0 && pos.y == 0,
                gpu: cards.cards.iter().find(|c| c.luid.LowPart == a.LowPart && c.luid.HighPart == a.HighPart).map(|c| c.info.name.clone()).unwrap_or_default(),
                id,
            });
        }
    }
    out
}

/// Root of the drive a file is on, for example `D:\`.
pub fn drive_of(path: &str) -> String {
    let mut buf = [0u16; 260];
    // SAFETY: the buffer length is passed in characters.
    let ok = unsafe { GetVolumePathNameW(wide(path).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok != 0 { from_wide(&buf) } else { Path::new(path).ancestors().last().map(|p| p.display().to_string()).unwrap_or_default() }
}

/// Asks a drive or disk one question. `path` is like `\\.\C:`.
pub(crate) fn ask_device<I, O: Default>(path: &str, code: u32, input: &I) -> Option<O> {
    // SAFETY: opens the device without read or write access, and passes matching sizes.
    unsafe {
        let h = CreateFileW(wide(path).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut out = O::default();
        let mut n = 0u32;
        let ok = DeviceIoControl(
            h,
            code,
            input as *const I as *const _,
            size_of::<I>() as u32,
            &mut out as *mut O as *mut _,
            size_of::<O>() as u32,
            &mut n,
            std::ptr::null_mut(),
        );
        CloseHandle(h);
        (ok != 0).then_some(out)
    }
}

/// Is this drive (`C:\`) a spinning disk? None if it does not say.
pub fn is_hdd(root: &str) -> Option<bool> {
    let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceSeekPenaltyProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    let d: DEVICE_SEEK_PENALTY_DESCRIPTOR = ask_device(&format!(r"\\.\{}", root.trim_end_matches('\\')), IOCTL_STORAGE_QUERY_PROPERTY, &q)?;
    Some(d.IncursSeekPenalty != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_dates() {
        assert_eq!(nvidia_version("32.0.15.9186"), "591.86");
        assert_eq!(nvidia_version("1.2"), "1.2");
        assert_eq!(iso_date("11-5-2026"), "2026-11-05");
        assert_eq!(iso_date("nonsense"), "");
        assert_eq!(drive_of(r"C:\Windows\explorer.exe"), r"C:\");
    }
}
