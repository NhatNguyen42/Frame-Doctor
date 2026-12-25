//! The graphics cards in this PC and their state, for every brand.

use fd_core::model::{GpuInfo, GpuSample, throttle};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows_sys::Win32::Foundation::LUID;

use crate::nvml::{self, Nvml};
use crate::util::from_wide;

// Parts of the graphics kernel interface that Task Manager reads its GPU figures from.
#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTOpenAdapterFromLuid(a: *mut OpenFromLuid) -> i32;
    fn D3DKMTQueryAdapterInfo(q: *const QueryInfo) -> i32;
    fn D3DKMTCloseAdapter(h: *const u32) -> i32;
}

#[repr(C)]
struct OpenFromLuid {
    luid: LUID,
    handle: u32,
}

#[repr(C)]
struct QueryInfo {
    adapter: u32,
    kind: u32,
    data: *mut core::ffi::c_void,
    size: u32,
}

const ADAPTER_ADDRESS: u32 = 6;
const SCHEDULING: u32 = 70;
const NODE_PERF: u32 = 61;
const ADAPTER_PERF: u32 = 62;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NodePerf {
    node: u32,
    physical: u32,
    hz: u64,
    max_hz: u64,
    max_hz_oc: u64,
    mv: u32,
    mv_max: u32,
    mv_max_oc: u32,
    latency: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct AdapterPerf {
    physical: u32,
    mem_hz: u64,
    mem_hz_max: u64,
    mem_hz_max_oc: u64,
    mem_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    power_tenths: u32,
    temp_tenths: u32,
    state_override: u8,
}

pub struct Card {
    pub luid: LUID,
    pub info: GpuInfo,
    kmt: u32,
    nvml: Option<usize>,
}

impl Card {
    /// The number under which Windows knows this card until the next restart.
    pub fn key(&self) -> u64 {
        (self.luid.HighPart as u32 as u64) << 32 | self.luid.LowPart as u64
    }

    /// The way performance counters spell this card, for example `luid_0x00000000_0x00012345`.
    pub fn counter_name(&self) -> String {
        format!("luid_0x{:08X}_0x{:08X}", self.luid.HighPart as u32, self.luid.LowPart)
    }
}

pub struct Cards {
    pub cards: Vec<Card>,
    nvml: Option<Nvml>,
}

// SAFETY: only holds plain handles and NVML, which is thread-safe.
unsafe impl Send for Cards {}

fn query<T: Default>(adapter: u32, kind: u32, mut v: T) -> Option<T> {
    let q = QueryInfo { adapter, kind, data: &mut v as *mut T as *mut _, size: size_of::<T>() as u32 };
    // SAFETY: the structure and its size match the request kind.
    (unsafe { D3DKMTQueryAdapterInfo(&q) } == 0).then_some(v)
}

/// Does the graphics card schedule its own work? None if no card with a screen offers that.
pub fn hardware_scheduling() -> Option<bool> {
    let c = Cards::find();
    let main = c.cards.iter().find(|c| c.info.has_display).or(c.cards.first())?;
    let bits = query(main.kmt, SCHEDULING, 0u32)?;
    // Bit 0: possible, bit 1: on.
    (bits & 1 != 0).then_some(bits & 2 != 0)
}

/// Memory of the biggest graphics card in this PC.
pub fn largest_memory_mb() -> f32 {
    static MB: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *MB.get_or_init(|| Cards::find().cards.iter().map(|c| c.info.vram_mb).fold(0.0, f32::max))
}

impl Cards {
    pub fn find() -> Cards {
        let nvml = Nvml::load();
        let mut cards = Vec::new();
        // SAFETY: standard DXGI enumeration.
        unsafe {
            let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return Cards { cards, nvml } };
            let mut i = 0;
            while let Ok(a) = f.EnumAdapters1(i) {
                i += 1;
                let Ok(d) = a.GetDesc1() else { continue };
                if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let luid = LUID { LowPart: d.AdapterLuid.LowPart, HighPart: d.AdapterLuid.HighPart };
                if cards.iter().any(|c: &Card| c.luid.LowPart == luid.LowPart && c.luid.HighPart == luid.HighPart) {
                    continue;
                }
                let mut o = OpenFromLuid { luid, handle: 0 };
                D3DKMTOpenAdapterFromLuid(&mut o);
                let vendor = match d.VendorId {
                    0x10de => "NVIDIA",
                    0x1002 | 0x1022 => "AMD",
                    0x8086 => "Intel",
                    _ => "",
                };
                let mut info = GpuInfo {
                    name: from_wide(&d.Description),
                    vendor: vendor.into(),
                    vram_mb: (d.DedicatedVideoMemory >> 20) as f32,
                    // A processor's built-in graphics borrow normal memory and only reserve a little.
                    discrete: d.DedicatedVideoMemory > 2 << 30,
                    has_display: a.EnumOutputs(0).is_ok(),
                    ..Default::default()
                };
                let addr = query(o.handle, ADAPTER_ADDRESS, [0u32; 3]);
                let nv = if vendor == "NVIDIA" { nvml.as_ref().and_then(|n| addr.and_then(|a| n.find(a[0], a[1]))) } else { None };
                if let (Some(n), Some(k)) = (&nvml, nv) {
                    let l = n.limits(k);
                    info.max_core_mhz = l.max_core_mhz;
                    info.power_limit_w = l.power_limit_w;
                    info.slow_temp_c = l.slow_temp_c;
                    info.pcie_gen_max = l.pcie_gen as u8;
                    info.pcie_width_max = l.pcie_width as u8;
                    if l.total_mb > 0.0 {
                        info.vram_mb = l.total_mb;
                    }
                    if l.bar1_mb > 0.0 {
                        info.resizable_bar = Some(l.bar1_mb > 512.0);
                    }
                    let live = n.live(k);
                    info.pcie_gen_now = live.pcie_gen as u8;
                    info.pcie_width_now = live.pcie_width as u8;
                } else if let Some(p) = query(o.handle, NODE_PERF, NodePerf::default()) {
                    info.max_core_mhz = (p.max_hz.max(p.max_hz_oc) / 1_000_000) as f32;
                }
                cards.push(Card { luid, info, kmt: o.handle, nvml: nv });
            }
        }
        Cards { cards, nvml }
    }

    /// Current state of every card, in the order of `cards`. Load and memory of non-NVIDIA cards
    /// come from performance counters and are filled in by the caller.
    pub fn sample(&self) -> Vec<GpuSample> {
        self.cards
            .iter()
            .map(|c| {
                if let (Some(n), Some(k)) = (&self.nvml, c.nvml) {
                    let l = n.live(k);
                    return GpuSample {
                        load: l.load,
                        core_mhz: l.core_mhz,
                        mem_mhz: l.mem_mhz,
                        temp_c: l.temp_c,
                        power_w: l.power_w,
                        vram_used_mb: l.used_mb,
                        throttle: nvml::throttle_bits(l.reasons),
                        pcie_gen: l.pcie_gen as u8,
                        pcie_width: l.pcie_width as u8,
                        fan: l.fan,
                    };
                }
                let mut s = GpuSample::default();
                if let Some(p) = query(c.kmt, NODE_PERF, NodePerf::default()) {
                    s.core_mhz = (p.hz / 1_000_000) as f32;
                }
                if let Some(p) = query(c.kmt, ADAPTER_PERF, AdapterPerf::default()) {
                    s.mem_mhz = (p.mem_hz / 1_000_000) as f32;
                    s.temp_c = p.temp_tenths as f32 / 10.0;
                    // Percent of the card's limit, not watts; the limit itself is unknown here.
                    let percent = p.power_tenths as f32 / 10.0;
                    if percent >= 99.0 && percent < 400.0 {
                        s.throttle |= throttle::POWER;
                    }
                }
                s
            })
            .collect()
    }
}

impl Drop for Cards {
    fn drop(&mut self) {
        for c in &self.cards {
            if c.kmt != 0 {
                // SAFETY: closes the handle opened in `find`.
                unsafe { D3DKMTCloseAdapter(&c.kmt) };
            }
        }
    }
}
