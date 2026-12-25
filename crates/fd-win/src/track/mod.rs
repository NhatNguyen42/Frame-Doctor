//! Turns the raw event stream into frames, and into what the PC did during each of them.

pub mod gpu;
pub mod present;
pub mod sched;
pub mod trail;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use fd_core::model::*;
use fd_core::pace::Pace;

use crate::etw::schema::{Decoder, Ev};
use crate::etw::session::Sink;
use crate::util::{FastMap, qpc_freq};
use gpu::GpuTracker;
use present::{Outcome, Present, PresentTracker, Runtime};
use sched::Sched;

/// A program that is putting pictures on the screen right now.
#[derive(Clone, Debug, Default)]
pub struct LiveProgram {
    pub pid: u32,
    pub fps: f32,
    pub mode: PresentMode,
    /// Time of its latest frame.
    pub last: i64,
    pub runtime: Runtime,
}

/// What the window shows while things are running.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub programs: Vec<LiveProgram>,
    /// Latest frames of the recorded game: (seconds since the start, milliseconds).
    pub recent: VecDeque<(f64, f32)>,
    pub frames: u64,
    pub spikes: u32,
    pub worst_ms: f32,
    /// Latest finished second of the recording.
    pub second: Option<Breakdown>,
    pub game_gone: bool,
    /// Time stamp of the newest event, to tell how fresh all this is.
    pub now: i64,
}

#[derive(Default)]
struct Chain {
    times: VecDeque<i64>,
    runtime: Runtime,
}

/// A frame that will be looked at closely.
struct Late {
    from: i64,
    to: i64,
    /// For a slow frame: when it ended in seconds, its length, and the usual length.
    spike: Option<(f64, f32, f32)>,
    /// It is about pictures appearing on the screen, not about frames being handed over.
    screen: bool,
}

/// Everything collected for the game being recorded.
struct Rec {
    pid: u32,
    /// Set by the owner once the trace runs; 0 until then.
    start: Arc<AtomicI64>,
    t0: i64,
    starts: Vec<(i64, u64)>,
    counts: FastMap<u64, u32>,
    main: u64,
    last: i64,
    pace: Pace,
    /// The same for pictures appearing on the screen.
    shown: i64,
    shown_pace: Pace,
    done: FastMap<i64, Present>,
    /// Frames to be looked at closely as soon as everything about them is known.
    late: VecDeque<Late>,
    spikes: Vec<Spike>,
    normal: Vec<Breakdown>,
    next_normal: i64,
    seconds: Vec<(i64, Breakdown)>,
    next_second: i64,
    runtime: Runtime,
    saw_d3d12: bool,
    udp_in: Vec<i64>,
    bytes_in: u64,
    bytes_out: u64,
    packets_in: u64,
    vram_spill: i64,
    spill_at: Vec<(i64, i64)>,
}

/// The finished measurements, before names and hardware data are added.
#[derive(Default)]
pub struct Raw {
    pub t0: i64,
    pub end: i64,
    pub frames: Vec<Frame>,
    pub seconds: Vec<(i64, Breakdown)>,
    pub spikes: Vec<Spike>,
    pub normal: Vec<Breakdown>,
    pub total: Breakdown,
    pub modules: Vec<sched::Module>,
    pub drivers: Vec<String>,
    pub api: String,
    pub started: Vec<(f64, String)>,
    pub ended: Vec<(f64, String)>,
    pub udp_in: Vec<f64>,
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// Graphics memory pushed out to normal memory: (seconds, megabytes).
    pub spill: Vec<(f64, f32)>,
    /// Size of the picture the game hands over, if known.
    pub size: (u32, u32),
    pub game_gone: bool,
}

pub struct Tracker {
    dec: Decoder,
    present: PresentTracker,
    gpu: GpuTracker,
    sched: Option<Sched>,
    chains: FastMap<(u32, u64), Chain>,
    modes: FastMap<u32, PresentMode>,
    rec: Option<Rec>,
    live: Arc<Mutex<Live>>,
    freq: i64,
    now: i64,
    next_publish: i64,
    size: (u32, u32),
}

const MAX_SPIKES: usize = 600;
const MAX_NORMAL: usize = 400;
/// How far back details stay available. Longer freezes are cut to this.
const KEEP_SECONDS: f64 = 8.0;

impl Tracker {
    /// Watches every program lightly, for the frame counter and for finding the game.
    pub fn light(live: Arc<Mutex<Live>>) -> Tracker {
        Tracker {
            dec: Decoder::default(),
            present: PresentTracker::default(),
            gpu: GpuTracker::default(),
            sched: None,
            chains: FastMap::default(),
            modes: FastMap::default(),
            rec: None,
            live,
            freq: qpc_freq(),
            now: 0,
            next_publish: 0,
            size: (0, 0),
        }
    }

    /// Records one program in full detail, counting from the time that `start` will be set to.
    pub fn record(live: Arc<Mutex<Live>>, pid: u32, start: Arc<AtomicI64>) -> Tracker {
        let mut t = Tracker::light(live);
        t.gpu.keep = (KEEP_SECONDS * t.freq as f64) as i64;
        t.sched = Some(Sched::new(pid, KEEP_SECONDS));
        t.rec = Some(Rec {
            pid,
            start,
            t0: i64::MAX,
            starts: Vec::new(),
            counts: FastMap::default(),
            main: 0,
            last: 0,
            pace: Pace::default(),
            shown: 0,
            shown_pace: Pace::default(),
            done: FastMap::default(),
            late: VecDeque::new(),
            spikes: Vec::new(),
            normal: Vec::new(),
            next_normal: 0,
            seconds: Vec::new(),
            next_second: i64::MAX,
            runtime: Runtime::Other,
            saw_d3d12: false,
            udp_in: Vec::new(),
            bytes_in: 0,
            bytes_out: 0,
            packets_in: 0,
            vram_spill: 0,
            spill_at: Vec::new(),
        });
        t
    }

    fn graphics_kernel(&mut self, ev: &Ev) {
        let (t, pid, tid) = (ev.time(), ev.pid(), ev.tid());
        macro_rules! f {
            ($($n:literal),*) => { self.dec.fields(ev, &[$($n),*]) };
        }
        match ev.id() {
            178 => {
                let f = f!("hContext", "SubmitSequence", "PacketType", "bPresent");
                let (ctx, seq, kind) = (ev.num(f[0]), ev.num(f[1]) as u32, ev.num(f[2]) as u32);
                self.gpu.queue_packet_start(ctx, seq, pid, t, kind == 4);
                self.present.queue_submit(tid, ctx, seq, kind, ev.num(f[3]) != 0);
            }
            244 => {
                let f = f!("hContext", "SubmitSequence");
                self.gpu.queue_packet_start(ev.num(f[0]), ev.num(f[1]) as u32, pid, t, true);
            }
            180 => {
                let f = f!("hContext", "SubmitSequence");
                let (ctx, seq) = (ev.num(f[0]), ev.num(f[1]) as u32);
                self.gpu.queue_packet_stop(ctx, seq, t);
                self.present.queue_complete(&mut self.gpu, ctx, seq, t);
            }
            175 | 177 => {
                let f = f!("hContext", "ulQueueSubmitSequence");
                let (ctx, seq) = (ev.num(f[0]), ev.num(f[1]) as u32);
                if seq != 0 {
                    if ev.id() == 175 { self.gpu.dma_start(ctx, seq, t) } else { self.gpu.dma_done(ctx, seq, t) }
                }
            }
            168 => {
                let f = f!("FlipInterval", "MMIOFlip");
                self.present.flip(pid, tid, t, ev.num(f[0]) as i32, ev.num(f[1]) != 0);
            }
            252 => {
                let f = f!("VidPnSourceId", "LayerIndex");
                self.present.flip_mpo(pid, tid, t, ev.num(f[0]) as u32, ev.num(f[1]) as u32);
            }
            266 => {
                let f = f!("SubmitSequence", "FlipInterval");
                self.present.independent_flip(ev.num(f[0]) as u32, ev.num(f[1]) as i32);
            }
            116 => {
                let f = f!("FlipSubmitSequence", "Flags");
                self.present.mmio_flip(ev.num(f[0]) as u32, t, ev.num(f[1]) & 2 != 0);
            }
            259 => {
                let f = f!("FlipSubmitSequence", "FlipEntryStatusAfterFlip");
                let status = (ev.version() >= 2 && f[1].found()).then(|| ev.num(f[1]) as u32);
                self.present.mmio_flip_mpo(&mut self.gpu, (ev.num(f[0]) >> 32) as u32, t, status);
            }
            17 => {
                let f = f!("FlipFenceId");
                let id = ev.num(f[0]);
                if id != 0 {
                    self.present.vsync((id >> 32) as u32, t);
                }
            }
            273 | 382 => {
                let addr = if ev.id() == 273 && ev.version() >= 1 { "PresentIdOrPhysicalAddress" } else { "ScannedPhysicalAddress" };
                let f = self.dec.fields(ev, &["PlaneCount", addr, "FlipEntryCount", "FlipSubmitSequence"]);
                let entries = ev.num(f[2]) as usize;
                if entries > 0 {
                    let planes = (0..ev.num(f[0]) as usize).filter(|i| ev.elem(f[1], *i) != 0).count();
                    let seqs: Vec<u32> = (0..entries.min(16)).map(|i| ev.elem(f[3], i)).filter(|s| *s != 0).map(|s| (s >> 32) as u32).collect();
                    self.present.vsync_planes(seqs.into_iter(), planes > 1, t);
                }
            }
            184 => {
                let f = f!("hWindow");
                self.present.present_info(tid, ev.num(f[0]));
            }
            171 | 215 => {
                let f = f!("Token", "TokenData", "Model");
                self.present.history_start(pid, tid, t, ev.num(f[0]), ev.num(f[1]), ev.num(f[2]) as u32);
            }
            172 => {
                let f = f!("Token");
                self.present.history_info(ev.num(f[0]), t);
            }
            166 => {
                let f = f!("hwnd", "bRedirectedPresent");
                self.present.blit(pid, tid, t, ev.num(f[0]), ev.num(f[1]) != 0);
            }
            501 => self.present.blit_cancel(tid),
            27 | 29 => {
                let f = f!("hDevice", "pDxgAdapter");
                self.gpu.device(ev.num(f[0]), ev.num(f[1]));
            }
            28 => {
                let f = f!("hDevice");
                self.gpu.device_gone(ev.num(f[0]));
            }
            30 | 32 => {
                let f = f!("hContext", "hDevice", "NodeOrdinal");
                // Contexts that already existed are described by the system, not by their owner.
                let owner = if ev.id() == 32 { 0 } else { pid };
                self.gpu.context(ev.num(f[0]), ev.num(f[1]), ev.num(f[2]) as u32, owner);
            }
            31 => {
                let f = f!("hContext");
                self.gpu.context_gone(ev.num(f[0]));
            }
            422 | 424 => {
                let f = f!("hContext", "ParentDxgHwQueue");
                self.gpu.hw_queue(ev.num(f[0]), ev.num(f[1]));
            }
            250 => {
                let f = f!("pDxgAdapter", "NodeOrdinal", "EngineType");
                self.gpu.engine_type(ev.num(f[0]), ev.num(f[1]) as u32, ev.num(f[2]) as u32);
            }
            370 => {
                let f = f!("Commitment", "ProcessId");
                if let Some(r) = self.rec.as_mut().filter(|r| r.pid == ev.num(f[1]) as u32) {
                    r.vram_spill = ev.num(f[0]) as i64;
                    r.spill_at.push((t, r.vram_spill));
                }
            }
            _ => {}
        }
    }

    fn window_manager(&mut self, ev: &Ev) {
        match ev.id() {
            201 => {
                let f = self.dec.fields(ev, &["CompositionSurfaceLuid", "PresentCount", "BindId", "DestWidth", "DestHeight"]);
                let key = (ev.num(f[0]), ev.num(f[1]), ev.num(f[2]));
                self.present.surface_token(ev.pid(), ev.tid(), ev.time(), key, (ev.num(f[3]) as u32, ev.num(f[4]) as u32));
            }
            301 => {
                let f = self.dec.fields(ev, &["CompositionSurfaceLuid", "PresentCount", "BindId", "NewState", "IndependentFlip"]);
                let key = (ev.num(f[0]), ev.num(f[1]), ev.num(f[2]));
                self.present.token_state(key, ev.num(f[3]) as u32, ev.num(f[4]) != 0);
            }
            _ => {}
        }
    }

    fn compositor(&mut self, ev: &Ev) {
        match ev.id() {
            64 => self.present.dwm_collect(),
            15 => self.present.dwm_present(ev.pid(), ev.tid()),
            69 | 70 | 101 => {
                let f = self.dec.fields(ev, &["ulFlipChain", "ulSerialNumber", "hwnd"]);
                self.present.dwm_flip_chain(ev.num(f[0]) as u32, ev.num(f[1]) as u32, ev.num(f[2]));
            }
            // luidSurface (a structure), bindId, PresentCount
            196 => self.present.dwm_surface((ev.u64_at(0), ev.u64_at(16), ev.u64_at(8))),
            _ => {}
        }
    }

    fn shaders(&mut self, ev: &Ev) {
        let Some(r) = self.rec.as_mut().filter(|r| r.pid == ev.pid()) else { return };
        r.saw_d3d12 = true;
        let Some(s) = self.sched.as_mut() else { return };
        match ev.id() {
            155 | 157 | 159 => s.shader_start(ev.tid(), ev.time()),
            156 | 158 | 160 => s.shader_stop(ev.tid(), ev.time()),
            161..=163 => {
                let missed = ev.u32_at(0).saturating_sub(ev.u32_at(4) + ev.u32_at(8));
                if missed > 0 {
                    s.shader_missed(ev.time(), missed);
                }
            }
            _ => {}
        }
    }

    fn network(&mut self, ev: &Ev) {
        let Some(r) = self.rec.as_mut().filter(|r| r.pid == ev.u32_at(0)) else { return };
        let bytes = ev.u32_at(4) as u64;
        match ev.id() {
            43 => {
                if r.udp_in.len() < 2_000_000 {
                    r.udp_in.push(ev.time());
                }
                r.packets_in += 1;
                r.bytes_in += bytes;
            }
            11 => r.bytes_in += bytes,
            10 | 42 => r.bytes_out += bytes,
            _ => {}
        }
    }

    /// Moves new frames from the present tracker to the counters and the recording.
    fn collect(&mut self) {
        let mut started = std::mem::take(&mut self.present.started);
        for (pid, chain, tid, t, runtime) in started.drain(..) {
            let c = self.chains.entry((pid, chain)).or_default();
            c.runtime = runtime;
            c.times.push_back(t);
            while c.times.front().is_some_and(|x| t - x > self.freq * 2) {
                c.times.pop_front();
            }
            if self.rec.as_ref().is_some_and(|r| r.pid == pid) {
                self.frame_started(chain, tid, t, runtime);
            }
        }
        self.present.started = started;

        while let Some(p) = self.present.done.pop_front() {
            if p.failed {
                continue;
            }
            if !p.lost {
                self.modes.insert(p.pid, p.mode);
            }
            if let Some(r) = self.rec.as_mut().filter(|r| r.pid == p.pid) {
                if p.dest.0 > 0 {
                    self.size = p.dest;
                }
                if !p.lost && p.shown > r.shown && p.swapchain == r.main {
                    let from = std::mem::replace(&mut r.shown, p.shown);
                    let ms = ((p.shown - from) as f64 * 1000.0 / self.freq as f64) as f32;
                    if from > r.t0
                        && let Some(normal) = r.shown_pace.push(ms)
                    {
                        let at = (p.shown - r.t0) as f64 / self.freq as f64;
                        r.late.push_back(Late { from, to: p.shown, spike: Some((at, ms, normal)), screen: true });
                    }
                }
                r.done.insert(p.start, p);
            }
        }
    }

    fn call_done(&mut self, tid: u32, t: i64) {
        if let Some(s) = self.sched.as_mut() {
            s.present_done(tid, t);
        }
    }

    fn frame_started(&mut self, chain: u64, tid: u32, t: i64, runtime: Runtime) {
        let (Some(r), Some(s)) = (self.rec.as_mut(), self.sched.as_mut()) else { return };
        s.note_present(tid, t);
        r.starts.push((t, chain));
        let n = r.counts.entry(chain).or_default();
        *n += 1;
        let n = *n;
        if chain != r.main {
            // The window with the most frames is the game itself; small helper windows are not.
            if n > r.counts.get(&r.main).copied().unwrap_or(0) + 30 || r.main == 0 {
                r.main = chain;
                r.runtime = runtime;
                r.last = 0;
                r.pace = Pace::default();
            } else {
                return;
            }
        }
        r.runtime = runtime;
        let prev = std::mem::replace(&mut r.last, t);
        if prev == 0 || t <= prev {
            return;
        }
        let ms = ((t - prev) as f64 * 1000.0 / self.freq as f64) as f32;
        let found = r.pace.push(ms);
        if prev < r.t0 {
            return;
        }
        let at = (t - r.t0) as f64 / self.freq as f64;
        {
            let mut l = self.live.lock().unwrap();
            l.frames += 1;
            l.recent.push_back((at, ms));
            while l.recent.len() > 3000 || l.recent.front().is_some_and(|f| at - f.0 > 12.0) {
                l.recent.pop_front();
            }
            if found.is_some() {
                l.spikes += 1;
                l.worst_ms = l.worst_ms.max(ms);
            }
        }
        if let Some(normal) = found {
            r.late.push_back(Late { from: prev, to: t, spike: Some((at, ms, normal)), screen: false });
        } else if t >= r.next_normal && r.normal.len() < MAX_NORMAL {
            let normal = r.pace.normal();
            if normal > 0.0 && (ms - normal).abs() < normal * 0.2 {
                r.late.push_back(Late { from: prev, to: t, spike: None, screen: false });
                r.next_normal = t + self.freq / 2;
            }
        }
    }

    /// Looks closely at frames that ended a moment ago. Interrupts are only logged when they are
    /// over, so right at the end of a frame it is not yet known who ended its last wait.
    fn look_back(&mut self, now: i64) {
        let (Some(r), Some(s)) = (self.rec.as_mut(), self.sched.as_mut()) else { return };
        while let Some(l) = r.late.pop_front_if(|l| now > l.to.saturating_add(self.freq / 400)) {
            let Some((at, ms, normal)) = l.spike else {
                r.normal.push(s.breakdown(l.from, l.to, &self.gpu, false, false));
                continue;
            };
            // When there are very many, the big ones are worth more than the small ones.
            let full = r.spikes.len() >= MAX_SPIKES;
            let smallest = if full { r.spikes.iter().enumerate().min_by(|a, b| a.1.ms.total_cmp(&b.1.ms)).map(|(i, s)| (i, s.ms)) } else { None };
            if smallest.is_none_or(|(_, m)| ms > m) {
                let lo = l.from.max(l.to - (KEEP_SECONDS * self.freq as f64) as i64);
                let b = s.breakdown(lo, l.to, &self.gpu, true, l.screen);
                if let Some((i, _)) = smallest {
                    r.spikes.swap_remove(i);
                }
                r.spikes.push(Spike { t: at, ms, normal_ms: normal, b, screen: l.screen, ..Default::default() });
            }
        }
    }

    fn seconds(&mut self, t: i64) {
        let (Some(r), Some(s)) = (self.rec.as_mut(), self.sched.as_mut()) else { return };
        while t >= r.next_second {
            let (lo, hi) = (r.next_second - self.freq, r.next_second);
            r.next_second += self.freq;
            // After a long gap (the PC slept or froze) there is nothing to say about the missing part.
            if t - hi > self.freq * 5 {
                r.next_second = t + self.freq;
            }
            s.refresh_shares(lo, hi);
            let mut b = s.breakdown(lo, hi, &self.gpu, true, false);
            b.shorten(12);
            let mut l = self.live.lock().unwrap();
            l.second = Some(b.clone());
            l.game_gone = s.game_gone;
            r.seconds.push((hi, b));
        }
    }

    fn publish(&mut self) {
        if self.now < self.next_publish {
            return;
        }
        self.next_publish = self.now + self.freq / 10;
        let now = self.now;
        let freq = self.freq;
        self.chains.retain(|_, c| c.times.back().is_some_and(|t| now - t < freq * 3));
        let mut best: FastMap<u32, LiveProgram> = FastMap::default();
        for ((pid, _), c) in &self.chains {
            let last = *c.times.back().unwrap_or(&0);
            let recent = c.times.iter().filter(|t| last - **t < freq).count();
            let first = c.times.iter().find(|t| last - **t < freq).copied().unwrap_or(last);
            let fps = if last > first { (recent - 1) as f32 * freq as f32 / (last - first) as f32 } else { 0.0 };
            let e = best.entry(*pid).or_default();
            if fps >= e.fps {
                *e = LiveProgram { pid: *pid, fps, mode: self.modes.get(pid).copied().unwrap_or_default(), last, runtime: c.runtime };
            }
        }
        best.remove(&self.present.dwm_pid);
        let mut l = self.live.lock().unwrap();
        l.now = now;
        l.programs = best.into_values().collect();
        l.programs.sort_by(|a, b| b.fps.total_cmp(&a.fps));
    }

    /// Wraps up a recording once all events are in. What came after `end` is left out: Windows
    /// needs a moment to close a trace, and that moment is not part of the game.
    pub fn finish(mut self, end: i64) -> Raw {
        self.collect();
        self.look_back(i64::MAX);
        let (Some(mut r), Some(s)) = (self.rec.take(), self.sched.take()) else { return Raw::default() };
        for p in self.present.unfinished(r.pid) {
            r.done.entry(p.start).or_insert(p);
        }
        if r.t0 == i64::MAX {
            r.t0 = end;
        }
        let end = end.min(self.now.max(r.t0));
        let last = (end - r.t0) as f64 / self.freq as f64;
        r.starts.retain(|x| x.0 <= end);
        r.seconds.retain(|x| x.0 <= end);
        r.spikes.retain(|x| x.t <= last);
        let sec = |t: i64| (t - r.t0) as f64 / self.freq as f64;
        let ms = |d: i64| (d as f64 * 1000.0 / self.freq as f64) as f32;

        // The chain with the most frames is the game.
        let main = r.counts.iter().max_by_key(|x| *x.1).map_or(0, |x| *x.0);
        let mut times: Vec<i64> = r.starts.iter().filter(|s| s.1 == main).map(|s| s.0).collect();
        times.sort_unstable();
        let mut frames = Vec::with_capacity(times.len());
        let mut last_shown = 0;
        for w in times.windows(2) {
            if w[0] < r.t0 {
                continue;
            }
            let mut f = Frame { t: sec(w[1]), ms: ms(w[1] - w[0]), sync: -1, ..Default::default() };
            if let Some(p) = r.done.get(&w[1]) {
                f.present_ms = ms(p.in_call);
                f.gpu_ms = ms(p.gpu.busy);
                f.mode = p.mode;
                f.sync = p.sync.clamp(-1, 8) as i8;
                f.tearing = p.tearing;
                f.dropped = !p.lost && p.outcome == Outcome::Dropped;
                if p.shown != 0 && !p.lost {
                    f.latency_ms = ms(p.shown - p.start).max(0.0);
                    if last_shown != 0 {
                        f.shown_ms = ms(p.shown - last_shown).max(0.0);
                    }
                    last_shown = p.shown;
                }
            }
            frames.push(f);
        }

        let has = |n: &str| s.game_mods.iter().any(|m| &*m.name == n);
        let api = match r.runtime {
            Runtime::D3d9 => "Direct3D 9",
            Runtime::Dxgi if r.saw_d3d12 || has("d3d12core.dll") => "Direct3D 12",
            Runtime::Dxgi if has("vulkan-1.dll") && !has("d3d11.dll") => "Vulkan",
            Runtime::Dxgi if has("d3d10.dll") && !has("d3d11.dll") => "Direct3D 10",
            Runtime::Dxgi => "Direct3D 11",
            Runtime::Other if has("vulkan-1.dll") => "Vulkan",
            Runtime::Other if has("opengl32.dll") => "OpenGL",
            Runtime::Other => "",
        };
        for sp in &mut r.spikes {
            s.name_files(&mut sp.b);
            let end = r.t0 + (sp.t * self.freq as f64) as i64;
            let from = end - (sp.ms as f64 / 1000.0 * self.freq as f64) as i64 - self.freq;
            sp.started = s.started.iter().filter(|x| x.0 >= from && x.0 <= end).map(|x| x.2.clone()).collect();
            sp.started.dedup();
            sp.started.truncate(5);
        }
        // A frame that was handed over late also shows up late. That is one hitch, not two.
        let own: Vec<(f64, f64)> = r.spikes.iter().filter(|s| !s.screen).map(|s| (s.t - s.ms as f64 / 1000.0, s.t)).collect();
        r.spikes.retain(|s| !s.screen || !own.iter().any(|o| o.0 < s.t + 0.1 && o.1 > s.t - s.ms as f64 / 1000.0 - 0.1));
        r.spikes.sort_by(|a, b| a.t.total_cmp(&b.t));
        let mut total = Breakdown::default();
        for (_, b) in &mut r.seconds {
            s.name_files(b);
            total.add(b);
            b.shorten(5);
            b.files.truncate(3);
        }
        total.shorten(20);
        let named = |v: &[(i64, u32, String)]| -> Vec<(f64, String)> {
            v.iter().filter(|x| x.0 >= r.t0 && x.0 <= end).map(|x| (sec(x.0), x.2.clone())).collect()
        };
        Raw {
            t0: r.t0,
            end,
            seconds: std::mem::take(&mut r.seconds),
            spikes: std::mem::take(&mut r.spikes),
            normal: std::mem::take(&mut r.normal),
            total,
            drivers: s.driver_names().map(str::to_string).collect(),
            api: api.into(),
            started: named(&s.started),
            ended: named(&s.ended),
            udp_in: r.udp_in.iter().filter(|t| **t >= r.t0 && **t <= end).map(|t| sec(*t)).collect(),
            bytes_in: r.bytes_in,
            bytes_out: r.bytes_out,
            spill: r.spill_at.iter().map(|(t, b)| (sec(*t).max(0.0), *b as f32 / 1_048_576.0)).collect(),
            size: self.size,
            game_gone: s.game_gone,
            modules: s.game_mods,
            frames,
        }
    }
}

impl Sink for Tracker {
    fn event(&mut self, ev: &Ev) {
        let t = ev.time();
        // The describing events at the start carry no useful time; keep the clock moving forward.
        self.now = self.now.max(t);
        if let Some(r) = self.rec.as_mut().filter(|r| r.t0 == i64::MAX) {
            let t0 = r.start.load(Relaxed);
            if t0 != 0 {
                r.t0 = t0;
                r.next_second = t0 + self.freq;
            }
        }
        self.look_back(t);
        match ev.rec.EventHeader.ProviderId.data1 {
            0x802ec45a => self.graphics_kernel(ev),
            0xca11c036 => match ev.id() {
                42 | 55 => {
                    let f = self.dec.fields(ev, &["pIDXGISwapChain", "Flags", "SyncInterval"]);
                    self.present.runtime_start(Runtime::Dxgi, ev.pid(), ev.tid(), t, ev.num(f[0]), ev.num(f[1]) as u32, ev.num(f[2]) as i32);
                }
                43 | 56 => {
                    self.present.runtime_stop(Runtime::Dxgi, ev.tid(), t, ev.u32_at(0));
                    self.call_done(ev.tid(), t);
                }
                _ => {}
            },
            0x783aca0a => match ev.id() {
                1 => {
                    let f = self.dec.fields(ev, &["pSwapchain", "Flags"]);
                    let flags = ev.num(f[1]) as u32;
                    // D3DPRESENT_FORCEIMMEDIATE
                    let sync = if flags & 0x100 != 0 { 0 } else { -1 };
                    self.present.runtime_start(Runtime::D3d9, ev.pid(), ev.tid(), t, ev.num(f[0]), 0, sync);
                }
                2 => {
                    self.present.runtime_stop(Runtime::D3d9, ev.tid(), t, ev.u32_at(0));
                    self.call_done(ev.tid(), t);
                }
                _ => {}
            },
            0x8c416c79 => self.window_manager(ev),
            0x9e9bba3c => self.compositor(ev),
            0x5d8087dd => self.shaders(ev),
            0x7dd42a49 => self.network(ev),
            _ => {
                // Finish the second before taking in what belongs to the next one.
                if self.rec.as_ref().is_some_and(|r| t >= r.next_second) {
                    self.seconds(t);
                }
                if let Some(s) = self.sched.as_mut() {
                    s.event(ev);
                }
                return;
            }
        }
        if !self.present.started.is_empty() || !self.present.done.is_empty() {
            self.collect();
        }
    }

    fn tick(&mut self) {
        self.publish();
    }
}
