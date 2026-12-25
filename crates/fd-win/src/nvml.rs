//! NVIDIA's own management library, loaded only if it is there. Read-only use.

use std::ffi::{CStr, c_char, c_void};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::*;

use crate::util::wide;

type Dev = *mut c_void;

macro_rules! nvml_api {
    ($($name:ident = $sym:literal : fn($($a:ty),*));* $(;)?) => {
        struct Api { $($name: Option<unsafe extern "C" fn($($a),*) -> i32>),* }
        impl Api {
            unsafe fn load(h: HMODULE) -> Api {
                // SAFETY: the signatures are those of NVIDIA's public header; a missing function is None.
                unsafe { Api { $($name: std::mem::transmute::<Option<unsafe extern "system" fn() -> isize>, _>(GetProcAddress(h, concat!($sym, "\0").as_ptr()))),* } }
            }
        }
    };
}

nvml_api! {
    init = "nvmlInit_v2": fn();
    shutdown = "nvmlShutdown": fn();
    driver = "nvmlSystemGetDriverVersion": fn(*mut c_char, u32);
    count = "nvmlDeviceGetCount_v2": fn(*mut u32);
    by_index = "nvmlDeviceGetHandleByIndex_v2": fn(u32, *mut Dev);
    pci = "nvmlDeviceGetPciInfo_v3": fn(Dev, *mut PciInfo);
    util = "nvmlDeviceGetUtilizationRates": fn(Dev, *mut [u32; 2]);
    clock = "nvmlDeviceGetClockInfo": fn(Dev, u32, *mut u32);
    max_clock = "nvmlDeviceGetMaxClockInfo": fn(Dev, u32, *mut u32);
    temp = "nvmlDeviceGetTemperature": fn(Dev, u32, *mut u32);
    temp_limit = "nvmlDeviceGetTemperatureThreshold": fn(Dev, u32, *mut u32);
    power = "nvmlDeviceGetPowerUsage": fn(Dev, *mut u32);
    power_limit = "nvmlDeviceGetEnforcedPowerLimit": fn(Dev, *mut u32);
    memory = "nvmlDeviceGetMemoryInfo": fn(Dev, *mut [u64; 3]);
    bar1 = "nvmlDeviceGetBAR1MemoryInfo": fn(Dev, *mut [u64; 3]);
    reasons = "nvmlDeviceGetCurrentClocksThrottleReasons": fn(Dev, *mut u64);
    link_gen = "nvmlDeviceGetCurrPcieLinkGeneration": fn(Dev, *mut u32);
    link_width = "nvmlDeviceGetCurrPcieLinkWidth": fn(Dev, *mut u32);
    max_gen = "nvmlDeviceGetMaxPcieLinkGeneration": fn(Dev, *mut u32);
    max_width = "nvmlDeviceGetMaxPcieLinkWidth": fn(Dev, *mut u32);
    fan = "nvmlDeviceGetFanSpeed": fn(Dev, *mut u32);
}

#[repr(C)]
struct PciInfo {
    legacy: [c_char; 16],
    domain: u32,
    bus: u32,
    device: u32,
    ids: u32,
    sub_ids: u32,
    bus_id: [c_char; 32],
}

pub struct Nvml {
    api: Api,
    devices: Vec<(u32, u32, Dev)>,
}

// SAFETY: NVML is documented as thread-safe, and its device handles are plain identifiers.
unsafe impl Send for Nvml {}

#[derive(Clone, Copy, Debug, Default)]
pub struct Live {
    pub load: f32,
    pub core_mhz: f32,
    pub mem_mhz: f32,
    pub temp_c: f32,
    pub power_w: f32,
    pub used_mb: f32,
    pub reasons: u64,
    pub pcie_gen: u32,
    pub pcie_width: u32,
    pub fan: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub max_core_mhz: f32,
    pub power_limit_w: f32,
    pub slow_temp_c: f32,
    pub total_mb: f32,
    /// Size of the window through which the processor reaches the card's memory.
    pub bar1_mb: f32,
    pub pcie_gen: u32,
    pub pcie_width: u32,
}

macro_rules! get {
    ($s:ident . $f:ident ( $($a:expr),* ) -> $t:ty) => {{
        let mut v: $t = Default::default();
        // SAFETY: calls into NVML with valid handles and an out value of the documented type.
        match $s.api.$f { Some(f) if unsafe { f($($a,)* &mut v) } == 0 => Some(v), _ => None }
    }};
}

impl Nvml {
    pub fn load() -> Option<Nvml> {
        // SAFETY: loads NVIDIA's library from the system folder only, then calls it as documented.
        unsafe {
            let h = LoadLibraryExW(wide("nvml.dll").as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if h.is_null() {
                return None;
            }
            let api = Api::load(h);
            if api.init?() != 0 {
                return None;
            }
            let mut s = Nvml { api, devices: Vec::new() };
            let mut n = 0;
            if s.api.count?(&mut n) != 0 {
                return Some(s);
            }
            for i in 0..n {
                let mut d: Dev = std::ptr::null_mut();
                let mut p: PciInfo = std::mem::zeroed();
                if s.api.by_index?(i, &mut d) == 0 && s.api.pci?(d, &mut p) == 0 {
                    s.devices.push((p.bus, p.device, d));
                }
            }
            Some(s)
        }
    }

    pub fn driver_version(&self) -> Option<String> {
        let mut b = [0 as c_char; 96];
        // SAFETY: NVML writes a terminated string of at most the given length.
        unsafe { (self.api.driver?(b.as_mut_ptr(), 96) == 0).then(|| CStr::from_ptr(b.as_ptr()).to_string_lossy().into_owned()) }
    }

    /// Finds a card by its place on the PCI bus.
    pub fn find(&self, bus: u32, device: u32) -> Option<usize> {
        self.devices.iter().position(|d| d.0 == bus && d.1 == device)
    }

    pub fn live(&self, i: usize) -> Live {
        let d = self.devices[i].2;
        let s = self;
        let mem = get!(s.memory(d) -> [u64; 3]);
        Live {
            load: get!(s.util(d) -> [u32; 2]).map_or(0.0, |u| u[0] as f32),
            core_mhz: get!(s.clock(d, 0) -> u32).unwrap_or(0) as f32,
            mem_mhz: get!(s.clock(d, 2) -> u32).unwrap_or(0) as f32,
            temp_c: get!(s.temp(d, 0) -> u32).unwrap_or(0) as f32,
            power_w: get!(s.power(d) -> u32).unwrap_or(0) as f32 / 1000.0,
            used_mb: mem.map_or(0.0, |m| (m[2] >> 20) as f32),
            reasons: get!(s.reasons(d) -> u64).unwrap_or(0),
            pcie_gen: get!(s.link_gen(d) -> u32).unwrap_or(0),
            pcie_width: get!(s.link_width(d) -> u32).unwrap_or(0),
            fan: get!(s.fan(d) -> u32).unwrap_or(0) as f32,
        }
    }

    pub fn limits(&self, i: usize) -> Limits {
        let d = self.devices[i].2;
        let s = self;
        Limits {
            max_core_mhz: get!(s.max_clock(d, 0) -> u32).unwrap_or(0) as f32,
            power_limit_w: get!(s.power_limit(d) -> u32).unwrap_or(0) as f32 / 1000.0,
            slow_temp_c: get!(s.temp_limit(d, 3) -> u32).or_else(|| get!(s.temp_limit(d, 1) -> u32)).unwrap_or(0) as f32,
            total_mb: get!(s.memory(d) -> [u64; 3]).map_or(0.0, |m| (m[0] >> 20) as f32),
            bar1_mb: get!(s.bar1(d) -> [u64; 3]).map_or(0.0, |m| (m[0] >> 20) as f32),
            pcie_gen: get!(s.max_gen(d) -> u32).unwrap_or(0),
            pcie_width: get!(s.max_width(d) -> u32).unwrap_or(0),
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        if let Some(f) = self.api.shutdown {
            // SAFETY: matches the successful init in `load`.
            unsafe { f() };
        }
    }
}

/// NVML's reasons for a lowered clock, in this app's terms.
pub fn throttle_bits(r: u64) -> u32 {
    use fd_core::model::throttle::*;
    let mut t = 0;
    if r & 0x1 != 0 {
        t |= IDLE;
    }
    if r & (0x2 | 0x10 | 0x100) != 0 {
        t |= APP_LIMIT;
    }
    if r & 0x4 != 0 {
        t |= POWER;
    }
    if r & (0x20 | 0x40) != 0 {
        t |= HEAT;
    }
    // The general "hardware slowdown" bit also comes with heat; only count it alone.
    if r & 0x80 != 0 || (r & 0x8 != 0 && r & 0x60 == 0) {
        t |= HARDWARE;
    }
    t
}
