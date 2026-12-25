//! One reading per second of clocks, load, memory, temperature and network.

use fd_core::model::Second;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, InternalGetWindowText, GetWindowThreadProcessId};

use crate::gpus::Cards;
use crate::nt::{self, CpuTimes};
use crate::pdh::{Counter, Query};
use crate::ping::Pinger;
use crate::util::from_wide;

pub struct Sensors {
    pub cards: Cards,
    query: Option<Query>,
    perf: Option<Counter>,
    freq: Option<Counter>,
    limit: Option<Counter>,
    disk_idle: Option<Counter>,
    engine: Option<Counter>,
    vram_used: Option<Counter>,
    game_vram: Option<Counter>,
    game_shared: Option<Counter>,
    last: Vec<CpuTimes>,
    ping: Option<Pinger>,
    game: u32,
    /// Which card holds the game's data, as an index into `cards`.
    pub game_card: Option<usize>,
}

impl Sensors {
    /// `game` = 0 watches the PC only.
    pub fn new(game: u32, with_ping: bool) -> Sensors {
        let cards = Cards::find();
        let query = Query::new();
        let add = |p: &str| query.as_ref().and_then(|q| q.add(p));
        let all_nvidia = cards.cards.iter().all(|c| c.info.vendor == "NVIDIA");
        let s = Sensors {
            perf: add(r"\Processor Information(_Total)\% Processor Performance"),
            freq: add(r"\Processor Information(_Total)\Processor Frequency"),
            limit: add(r"\Processor Information(_Total)\% Performance Limit"),
            disk_idle: add(r"\PhysicalDisk(*)\% Idle Time"),
            // Costly with many programs open, so only where NVIDIA's library cannot answer.
            engine: if all_nvidia { None } else { add(r"\GPU Engine(*engtype_3D)\Utilization Percentage") },
            vram_used: if all_nvidia { None } else { add(r"\GPU Adapter Memory(*)\Dedicated Usage") },
            game_vram: if game != 0 { add(&format!(r"\GPU Process Memory(pid_{game}_*)\Dedicated Usage")) } else { None },
            game_shared: if game != 0 { add(&format!(r"\GPU Process Memory(pid_{game}_*)\Shared Usage")) } else { None },
            last: nt::cpu_times(),
            ping: with_ping.then(Pinger::start),
            cards,
            query,
            game,
            game_card: None,
        };
        if let Some(q) = &s.query {
            q.collect();
        }
        s
    }

    /// Reads everything. Rates cover the time since the previous call.
    pub fn sample(&mut self) -> Second {
        let mut s = Second { cpu_limit: 100.0, ..Default::default() };
        let now = nt::cpu_times();
        let (mut busy_all, mut total_all) = (0i64, 0i64);
        for (a, b) in self.last.iter().zip(&now) {
            // Kernel time includes idle time here.
            let total = (b.kernel - a.kernel) + (b.user - a.user);
            let busy = total - (b.idle - a.idle);
            if total > 0 {
                s.core_max = s.core_max.max(busy as f32 * 100.0 / total as f32);
                busy_all += busy;
                total_all += total;
            }
        }
        if total_all > 0 {
            s.cpu_load = (busy_all as f32 * 100.0 / total_all as f32).clamp(0.0, 100.0);
        }
        s.core_max = s.core_max.clamp(0.0, 100.0);
        self.last = now;

        let mut p = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        // SAFETY: fills the structure whose size is set.
        if unsafe { GetPerformanceInfo(&mut p, p.cb) } != 0 {
            let mb = |pages: usize| (pages * (p.PageSize >> 10)) as f32 / 1024.0;
            s.ram_used_mb = mb(p.PhysicalTotal - p.PhysicalAvailable);
            s.ram_avail_mb = mb(p.PhysicalAvailable);
            s.commit_mb = mb(p.CommitTotal);
            s.commit_limit_mb = mb(p.CommitLimit);
        }

        s.gpus = self.cards.sample();
        if let Some(q) = &self.query {
            q.collect();
            let perf = q.value(self.perf);
            let freq = q.value(self.freq);
            if let (Some(p), Some(f)) = (perf, freq) {
                s.cpu_mhz = (f * p / 100.0) as f32;
            }
            if let Some(l) = q.value(self.limit) {
                s.cpu_limit = l as f32;
            }
            s.disk_busy = q
                .values(self.disk_idle)
                .into_iter()
                .filter(|(n, _)| n != "_Total")
                .map(|(_, idle)| (100.0 - idle).clamp(0.0, 100.0) as f32)
                .fold(0.0, f32::max);
            for (name, v) in q.values(self.engine) {
                if let Some(i) = self.card_of(&name)
                    && self.cards.cards[i].info.vendor != "NVIDIA"
                {
                    s.gpus[i].load = (s.gpus[i].load + v as f32).min(100.0);
                }
            }
            for (name, v) in q.values(self.vram_used) {
                if let Some(i) = self.card_of(&name)
                    && self.cards.cards[i].info.vendor != "NVIDIA"
                {
                    s.gpus[i].vram_used_mb = (v / 1_048_576.0) as f32;
                }
            }
            let mut best = (0.0, None);
            for (name, v) in q.values(self.game_vram) {
                s.game_vram_mb += (v / 1_048_576.0) as f32;
                if v > best.0 {
                    best = (v, self.card_of(&name));
                }
            }
            if best.1.is_some() {
                self.game_card = best.1;
            }
            s.vram_shared_mb = q.values(self.game_shared).iter().map(|(_, v)| (v / 1_048_576.0) as f32).sum();
        }
        if let Some(p) = &self.ping {
            (s.ping_router_ms, s.ping_net_ms) = p.latest();
        } else {
            (s.ping_router_ms, s.ping_net_ms) = (-2.0, -2.0);
        }
        if self.game != 0 {
            s.focused = foreground().is_some_and(|f| f.pid == self.game);
        }
        s
    }

    fn card_of(&self, counter: &str) -> Option<usize> {
        self.cards.cards.iter().position(|c| counter.to_ascii_lowercase().contains(&c.counter_name().to_ascii_lowercase()))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Foreground {
    pub pid: u32,
    pub title: String,
    pub width: i32,
    pub height: i32,
}

/// The window the player is looking at.
pub fn foreground() -> Option<Foreground> {
    // SAFETY: reads properties of a window handle; a stale handle only makes the calls fail.
    unsafe {
        let h = GetForegroundWindow();
        if h.is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        let mut buf = [0u16; 200];
        InternalGetWindowText(h, buf.as_mut_ptr(), buf.len() as i32);
        let mut r = RECT::default();
        GetWindowRect(h, &mut r);
        Some(Foreground { pid, title: from_wide(&buf), width: r.right - r.left, height: r.bottom - r.top })
    }
}
