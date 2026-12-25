//! Follows every frame from the moment a program hands it over until it is on the screen.
//!
//! The rules for which Windows event means what are those of Intel's PresentMon 2.6.1
//! (PresentMonTraceConsumer.cpp, MIT licence, see THIRD_PARTY.md), rewritten for this app and
//! reduced to what the diagnosis needs.

use std::collections::{BTreeMap, HashSet, VecDeque};

use fd_core::model::PresentMode;

use super::gpu::{FrameGpu, GpuTracker};
use crate::util::FastMap;

type Id = u32;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Runtime {
    Dxgi,
    D3d9,
    /// Vulkan, OpenGL and everything else that does not announce its frames itself.
    #[default]
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Outcome {
    #[default]
    Unknown,
    Shown,
    Dropped,
}

#[derive(Clone, Debug, Default)]
pub struct Present {
    pub start: i64,
    pub pid: u32,
    pub tid: u32,
    /// Ticks spent inside the present call.
    pub in_call: i64,
    pub gpu: FrameGpu,
    pub ready: i64,
    pub swapchain: u64,
    pub sync: i32,
    pub flags: u32,
    /// When it appeared on screen, 0 if it did not.
    pub shown: i64,
    pub outcome: Outcome,
    pub runtime: Runtime,
    pub mode: PresentMode,
    pub tearing: bool,
    pub dest: (u32, u32),
    pub failed: bool,
    pub lost: bool,

    surface: (u64, u64, u64),
    token: u64,
    token_data: u64,
    hwnd: u64,
    submit: u32,
    driver_tid: u32,
    dependents: Vec<Id>,
    wait_flip: bool,
    wait_mpo: bool,
    seen_dxgk: bool,
    seen_win32k: bool,
    seen_in_frame: bool,
    gpu_done: bool,
    completed: bool,
    in_dwm_wait: bool,
    wait_stop: bool,
}

const PRESENT_TEST: u32 = 0x1;
const PRESENT_DO_NOT_SEQUENCE: u32 = 0x2;
const MAX_TRACKED: usize = 2048;

#[derive(Default)]
pub struct PresentTracker {
    next: Id,
    all: FastMap<Id, Present>,
    order: VecDeque<Id>,
    by_thread: FastMap<u32, Id>,
    by_pid: FastMap<u32, BTreeMap<(i64, Id), ()>>,
    by_submit: FastMap<u32, Vec<(u64, Id)>>,
    by_token: FastMap<u64, Id>,
    by_token_data: FastMap<u64, Id>,
    by_surface: FastMap<(u64, u64, u64), Id>,
    last_by_window: FastMap<u64, Id>,
    dwm_wait: Vec<Id>,
    pub dwm_pid: u32,
    dwm_tid: u32,
    any_completed: bool,
    finished: VecDeque<Id>,
    /// Frames whose journey is over, in the order they were completed.
    pub done: VecDeque<Present>,
    /// Frames that have just been handed over: (process, swap chain, thread, time, runtime).
    pub started: Vec<(u32, u64, u32, i64, Runtime)>,
}

impl PresentTracker {
    fn p(&mut self, id: Id) -> &mut Present {
        self.all.entry(id).or_default()
    }

    // ----- what the graphics libraries report -----

    pub fn runtime_start(&mut self, rt: Runtime, pid: u32, tid: u32, t: i64, chain: u64, flags: u32, sync: i32) {
        if flags & PRESENT_TEST != 0 {
            return;
        }
        let p = Present { start: t, pid, tid, runtime: rt, swapchain: chain, flags, sync, ..Default::default() };
        self.track(p);
    }

    pub fn runtime_stop(&mut self, rt: Runtime, tid: u32, t: i64, result: u32) {
        let Some(&id) = self.by_thread.get(&tid) else { return };
        let p = self.p(id);
        p.runtime = rt;
        p.in_call = (t - p.start).max(1);
        if p.wait_stop {
            p.wait_stop = false;
            self.by_thread.remove(&tid);
            self.release();
            return;
        }
        if result & 0x8000_0000 != 0 {
            p.failed = true;
            self.complete(id);
            return;
        }
        let hidden = match rt {
            // Occluded, mode change in progress, no desktop access.
            Runtime::Dxgi => matches!(result, 0x087A_0001 | 0x087A_0008 | 0x087A_0005),
            Runtime::D3d9 => result == 0x0876_0878,
            Runtime::Other => false,
        };
        if hidden {
            p.outcome = Outcome::Dropped;
            self.complete(id);
            return;
        }
        self.by_thread.remove(&tid);
    }

    // ----- what the Windows graphics kernel reports -----

    pub fn blit(&mut self, pid: u32, tid: u32, t: i64, hwnd: u64, redirected: bool) {
        let id = loop {
            let id = self.find_or_create(pid, tid, t);
            if self.p(id).mode == PresentMode::Unknown {
                break id;
            }
            self.lose(id);
        };
        let p = self.p(id);
        p.hwnd = hwnd;
        if redirected {
            p.mode = PresentMode::ComposedCopyCpu;
            p.tearing = false;
        } else {
            p.mode = PresentMode::LegacyCopy;
            p.tearing = true;
        }
    }

    pub fn blit_cancel(&mut self, tid: u32) {
        if let Some(&id) = self.by_thread.get(&tid) {
            self.p(id).outcome = Outcome::Dropped;
            self.complete(id);
        }
    }

    fn flip_common(&mut self, pid: u32, tid: u32, t: i64) -> Option<Id> {
        let id = loop {
            if let Some(&id) = self.by_thread.get(&tid) {
                let p = self.p(id);
                if p.seen_dxgk || (p.submit != 0 && p.in_call != 0 && p.runtime != Runtime::Other) {
                    self.lose(id);
                    continue;
                }
                if p.runtime != Runtime::Other {
                    // One frame can report several flips; only the first one counts.
                    if p.mode != PresentMode::Unknown {
                        return None;
                    }
                    break id;
                }
                self.by_thread.remove(&tid);
            }
            break self.track(Present { start: t, pid, tid, ..Default::default() });
        };
        self.p(id).mode = PresentMode::LegacyFlip;
        if tid == self.dwm_tid {
            // Windows' own compositor is showing a new picture: everything waiting goes with it.
            let waiting = std::mem::take(&mut self.dwm_wait);
            for &w in &waiting {
                self.p(w).in_dwm_wait = false;
            }
            self.p(id).dependents = waiting;
        }
        Some(id)
    }

    pub fn flip(&mut self, pid: u32, tid: u32, t: i64, interval: i32, mmio: bool) {
        if let Some(id) = self.flip_common(pid, tid, t) {
            let p = self.p(id);
            p.sync = interval;
            if mmio {
                p.wait_flip = true;
            } else if interval == 0 {
                p.tearing = true;
            }
        }
    }

    pub fn flip_mpo(&mut self, pid: u32, tid: u32, t: i64, source: u32, layer: u32) {
        if let Some(id) = self.flip_common(pid, tid, t) {
            let p = self.p(id);
            p.wait_flip = true;
            p.wait_mpo = true;
            if p.swapchain == 0 {
                p.swapchain = (source as u64) << 32 | layer as u64;
            }
        }
    }

    pub fn independent_flip(&mut self, seq: u32, interval: i32) {
        if let Some(id) = self.by_sequence(seq) {
            let p = self.p(id);
            p.mode = PresentMode::IndependentFlip;
            p.sync = interval;
        }
    }

    pub fn queue_submit(&mut self, tid: u32, ctx: u64, seq: u32, packet_type: u32, is_present: bool) {
        const MMIO_FLIP: u32 = 3;
        const SOFTWARE: u32 = 7;
        if packet_type != MMIO_FLIP && packet_type != SOFTWARE && !is_present {
            return;
        }
        let Some(&id) = self.by_thread.get(&tid) else { return };
        let p = self.p(id);
        if p.submit == 0 {
            p.submit = seq;
            let v = self.by_submit.entry(seq).or_default();
            v.retain(|(c, _)| *c != ctx);
            v.push((ctx, id));
        }
    }

    pub fn queue_complete(&mut self, gpu: &mut GpuTracker, ctx: u64, seq: u32, t: i64) {
        let Some(id) = self.by_submit.get(&seq).and_then(|v| v.iter().find(|(c, _)| *c == ctx)).map(|x| x.1) else { return };
        self.finish_gpu(gpu, id, t);
        let p = self.p(id);
        if p.mode == PresentMode::LegacyCopy || (p.mode == PresentMode::LegacyFlip && !p.wait_flip) {
            if p.ready == 0 {
                p.ready = t;
            }
            p.shown = t;
            p.outcome = Outcome::Shown;
            if p.seen_dxgk || p.mode != PresentMode::LegacyCopy {
                self.complete(id);
            }
        }
    }

    fn finish_gpu(&mut self, gpu: &mut GpuTracker, id: Id, t: i64) {
        let p = self.p(id);
        if !p.gpu_done {
            p.gpu_done = true;
            p.gpu = gpu.frame_done(p.pid, t);
            p.ready = if p.gpu.ready != 0 { p.gpu.ready } else if p.ready != 0 { p.ready } else { t };
        }
    }

    /// Some events only carry the sequence number. If two frames share it, the older one is meant.
    fn by_sequence(&self, seq: u32) -> Option<Id> {
        self.by_submit.get(&seq)?.iter().map(|x| x.1).min_by_key(|id| self.all.get(id).map_or(i64::MAX, |p| p.start))
    }

    pub fn mmio_flip(&mut self, seq: u32, t: i64, immediate: bool) {
        let Some(id) = self.by_sequence(seq) else { return };
        let p = self.p(id);
        p.ready = t;
        if p.mode == PresentMode::ComposedFlip {
            p.mode = PresentMode::IndependentFlip;
        }
        if immediate {
            p.shown = t;
            p.outcome = Outcome::Shown;
            p.tearing = true;
            if p.mode == PresentMode::LegacyFlip {
                self.complete(id);
            }
        }
    }

    /// `status`: what the flip still waits for; 5 = the next refresh, 15 = the next line.
    pub fn mmio_flip_mpo(&mut self, gpu: &mut GpuTracker, seq: u32, t: i64, status: Option<u32>) {
        const WAIT_VSYNC: u32 = 5;
        const WAIT_HSYNC: u32 = 15;
        let Some(id) = self.by_sequence(seq) else { return };
        self.finish_gpu(gpu, id, t);
        let Some(status) = status else { return };
        if status == WAIT_VSYNC {
            return;
        }
        let p = self.p(id);
        p.tearing = true;
        if status != WAIT_HSYNC {
            p.shown = t;
            p.outcome = Outcome::Shown;
            if p.mode == PresentMode::LegacyFlip {
                self.complete(id);
            }
        }
    }

    pub fn vsync(&mut self, seq: u32, t: i64) {
        let Some(id) = self.by_sequence(seq) else { return };
        let p = self.p(id);
        p.shown = t;
        p.outcome = Outcome::Shown;
        if p.mode == PresentMode::LegacyFlip && !p.wait_mpo {
            self.complete(id);
        }
    }

    pub fn vsync_planes(&mut self, seqs: impl Iterator<Item = u32>, several: bool, t: i64) {
        for seq in seqs {
            let Some(id) = self.by_sequence(seq) else { continue };
            let p = self.p(id);
            if several && matches!(p.mode, PresentMode::IndependentFlip | PresentMode::ComposedFlip) {
                p.mode = PresentMode::HardwareComposed;
            }
            // The plain refresh event came first and is more exact.
            if p.outcome != Outcome::Shown {
                p.shown = t;
                p.outcome = Outcome::Shown;
            }
            self.complete(id);
        }
    }

    pub fn present_info(&mut self, tid: u32, hwnd: u64) {
        let Some(&id) = self.by_thread.get(&tid) else { return };
        let p = self.p(id);
        p.seen_dxgk = true;
        if p.hwnd == 0 {
            p.hwnd = hwnd;
        }
        let (rt, owner, finish) = (p.runtime, p.tid, p.mode == PresentMode::LegacyCopy && p.shown != 0);
        if rt == Runtime::Other || owner != tid {
            self.by_thread.remove(&tid);
        }
        if finish {
            self.complete(id);
        }
    }

    /// `model`: 1 = old GDI drawing (ignored), 7 = an app that only feeds the compositor.
    pub fn history_start(&mut self, pid: u32, tid: u32, t: i64, token: u64, token_data: u64, model: u32) {
        if model == 1 {
            return;
        }
        let id = loop {
            let id = self.find_or_create(pid, tid, t);
            if self.p(id).token == 0 {
                break id;
            }
            self.lose(id);
        };
        let p = self.p(id);
        p.ready = 0;
        p.tearing = false;
        p.token = token;
        if p.shown != 0 {
            p.shown = 0;
            p.outcome = Outcome::Unknown;
        }
        if let Some(&old) = self.by_token.get(&token)
            && old != id
        {
            self.lose(old);
        }
        self.by_token.insert(token, id);
        match self.p(id).mode {
            PresentMode::LegacyCopy => self.p(id).mode = PresentMode::ComposedCopyGpu,
            PresentMode::Unknown => {
                if model == 7 {
                    self.lose(id);
                } else {
                    self.p(id).mode = PresentMode::ComposedFlip;
                }
            }
            PresentMode::ComposedCopyCpu => {
                if token_data == 0 {
                    self.wait_for_dwm(id);
                } else {
                    self.by_token_data.insert(token_data, id);
                    self.p(id).token_data = token_data;
                }
            }
            _ => {}
        }
    }

    pub fn history_info(&mut self, token: u64, t: i64) {
        let Some(id) = self.by_token.remove(&token) else { return };
        let p = self.p(id);
        p.ready = if p.ready == 0 { t } else { p.ready.min(t) };
        let (mode, win32k, hwnd) = (p.mode, p.seen_win32k, p.hwnd);
        if mode == PresentMode::ComposedFlip && !win32k {
            self.wait_for_dwm(id);
        }
        if mode == PresentMode::ComposedCopyGpu {
            self.last_by_window.insert(hwnd, id);
        }
    }

    fn wait_for_dwm(&mut self, id: Id) {
        if !self.p(id).in_dwm_wait {
            self.p(id).in_dwm_wait = true;
            self.dwm_wait.push(id);
        }
    }

    // ----- what the window manager reports -----

    pub fn surface_token(&mut self, pid: u32, tid: u32, t: i64, key: (u64, u64, u64), dest: (u32, u32)) {
        let id = loop {
            let id = self.find_or_create(pid, tid, t);
            if !self.p(id).seen_win32k {
                break id;
            }
            self.lose(id);
        };
        let p = self.p(id);
        p.mode = PresentMode::ComposedFlip;
        p.seen_win32k = true;
        p.dest = dest;
        p.surface = key;
        self.by_surface.insert(key, id);
    }

    pub fn token_state(&mut self, key: (u64, u64, u64), state: u32, independent: bool) {
        const IN_FRAME: u32 = 3;
        const CONFIRMED: u32 = 4;
        const DISCARDED: u32 = 6;
        let Some(&id) = self.by_surface.get(&key) else { return };
        match state {
            IN_FRAME => {
                let p = self.p(id);
                p.seen_in_frame = true;
                if independent && p.mode == PresentMode::ComposedFlip {
                    p.mode = PresentMode::IndependentFlip;
                }
                let hwnd = p.hwnd;
                if hwnd != 0
                    && let Some(prev) = self.last_by_window.insert(hwnd, id)
                    && prev != id
                {
                    // A newer picture of the same window is being used; the older one never will be.
                    let q = self.p(prev);
                    if q.shown == 0 {
                        q.outcome = Outcome::Dropped;
                    }
                    self.forget_sequence(prev);
                }
            }
            CONFIRMED => {
                let p = self.p(id);
                let hwnd = p.hwnd;
                if p.outcome == Outcome::Unknown && p.flags & PRESENT_DO_NOT_SEQUENCE != 0 {
                    p.outcome = Outcome::Dropped;
                    self.forget_sequence(id);
                }
                if hwnd != 0 {
                    self.last_by_window.remove(&hwnd);
                }
            }
            DISCARDED => {
                self.by_surface.remove(&key);
                let p = self.p(id);
                p.surface = (0, 0, 0);
                if !p.seen_in_frame && p.outcome == Outcome::Unknown {
                    p.outcome = Outcome::Dropped;
                    self.complete(id);
                } else if p.mode != PresentMode::ComposedFlip {
                    self.complete(id);
                }
            }
            _ => {}
        }
    }

    // ----- what the compositor (DWM) reports -----

    pub fn dwm_present(&mut self, pid: u32, tid: u32) {
        self.dwm_pid = pid;
        self.dwm_tid = tid;
    }

    pub fn dwm_collect(&mut self) {
        for (_, id) in std::mem::take(&mut self.last_by_window) {
            if matches!(self.p(id).mode, PresentMode::ComposedCopyGpu | PresentMode::ComposedCopyCpu) {
                self.wait_for_dwm(id);
            }
        }
    }

    pub fn dwm_flip_chain(&mut self, chain: u32, serial: u32, hwnd: u64) {
        if let Some(id) = self.by_token_data.remove(&((chain as u64) << 32 | serial as u64)) {
            self.p(id).token_data = 0;
            self.last_by_window.insert(hwnd, id);
        }
    }

    pub fn dwm_surface(&mut self, key: (u64, u64, u64)) {
        if let Some(&id) = self.by_surface.get(&key)
            && self.p(id).seen_in_frame
        {
            self.wait_for_dwm(id);
        }
    }

    // ----- bookkeeping -----

    fn track(&mut self, p: Present) -> Id {
        while self.order.len() >= MAX_TRACKED {
            let Some(old) = self.order.pop_front() else { break };
            if self.all.get(&old).is_some_and(|p| !p.completed || p.wait_stop) {
                self.lose(old);
            }
        }
        self.next = self.next.wrapping_add(1);
        let id = self.next;
        self.started.push((p.pid, p.swapchain, p.tid, p.start, p.runtime));
        self.by_pid.entry(p.pid).or_default().insert((p.start, id), ());
        let tid = p.tid;
        self.all.insert(id, p);
        self.order.push_back(id);
        self.set_thread(tid, id);
        id
    }

    fn set_thread(&mut self, tid: u32, id: Id) {
        if let Some(&old) = self.by_thread.get(&tid)
            && old != id
        {
            self.lose(old);
        }
        self.by_thread.insert(tid, id);
    }

    fn find_or_create(&mut self, pid: u32, tid: u32, t: i64) -> Id {
        if let Some(&id) = self.by_thread.get(&tid) {
            return id;
        }
        // The driver may hand frames to Windows from a thread of its own. Then the oldest frame of
        // this program that nothing further is known about is the one.
        let waiting = self.by_pid.get(&pid).and_then(|m| {
            m.keys().map(|k| k.1).find(|id| {
                self.all.get(id).is_some_and(|p| p.driver_tid == 0 && !p.seen_dxgk && !p.seen_win32k && p.mode == PresentMode::Unknown)
            })
        });
        if let Some(id) = waiting {
            self.p(id).driver_tid = tid;
            self.set_thread(tid, id);
            return id;
        }
        self.track(Present { start: t, pid, tid, sync: -1, ..Default::default() })
    }

    fn forget_sequence(&mut self, id: Id) {
        let seq = std::mem::take(&mut self.p(id).submit);
        if seq != 0
            && let Some(v) = self.by_submit.get_mut(&seq)
        {
            v.retain(|x| x.1 != id);
            if v.is_empty() {
                self.by_submit.remove(&seq);
            }
        }
    }

    fn untrack(&mut self, id: Id) {
        self.forget_sequence(id);
        let p = self.all.entry(id).or_default();
        let (tid, dtid, wait_stop) = (p.tid, p.driver_tid, p.wait_stop);
        let (pid, start) = (p.pid, p.start);
        let surface = std::mem::take(&mut p.surface);
        let token = std::mem::take(&mut p.token);
        let token_data = std::mem::take(&mut p.token_data);
        let hwnd = std::mem::take(&mut p.hwnd);
        let in_dwm = std::mem::take(&mut p.in_dwm_wait);
        if !wait_stop && self.by_thread.get(&tid) == Some(&id) {
            self.by_thread.remove(&tid);
        }
        if dtid != 0 && dtid != tid && self.by_thread.get(&dtid) == Some(&id) {
            self.by_thread.remove(&dtid);
        }
        if let Some(m) = self.by_pid.get_mut(&pid) {
            m.remove(&(start, id));
            if m.is_empty() {
                self.by_pid.remove(&pid);
            }
        }
        if surface != (0, 0, 0) && self.by_surface.get(&surface) == Some(&id) {
            self.by_surface.remove(&surface);
        }
        if token != 0 && self.by_token.get(&token) == Some(&id) {
            self.by_token.remove(&token);
        }
        if token_data != 0 && self.by_token_data.get(&token_data) == Some(&id) {
            self.by_token_data.remove(&token_data);
        }
        if hwnd != 0 && self.last_by_window.get(&hwnd) == Some(&id) {
            self.last_by_window.remove(&hwnd);
        }
        if in_dwm {
            self.dwm_wait.retain(|x| *x != id);
        }
    }

    /// Gives up on a frame because an event about it must have gone missing.
    fn lose(&mut self, id: Id) {
        let p = self.p(id);
        p.lost = true;
        if p.completed {
            if p.wait_stop {
                p.wait_stop = false;
                let (tid, dtid) = (p.tid, p.driver_tid);
                for t in [tid, dtid] {
                    if self.by_thread.get(&t) == Some(&id) {
                        self.by_thread.remove(&t);
                    }
                }
                self.release();
            } else {
                // Finished already; only a stale thread entry can lead here.
                self.by_thread.retain(|_, v| *v != id);
            }
        } else {
            self.complete(id);
        }
    }

    fn complete(&mut self, id: Id) {
        if !self.any_completed && !self.p(id).lost {
            // The first frame that works out shows that all event sources are running. What was
            // half-seen before that is thrown away, so that start and end times cannot get mixed up.
            self.any_completed = true;
            let all: Vec<Id> = self.by_pid.values().flat_map(|m| m.keys().map(|k| k.1)).collect();
            for i in all {
                self.lose(i);
            }
            return;
        }
        let p = self.p(id);
        if p.completed {
            return;
        }
        p.completed = true;
        if !p.lost && p.runtime != Runtime::Other && p.in_call == 0 {
            p.wait_stop = true;
        }
        let (lost, outcome, shown) = (p.lost, p.outcome, p.shown);
        let (pid, start, chain) = (p.pid, p.start, p.swapchain);
        let deps = std::mem::take(&mut p.dependents);
        if !deps.is_empty() {
            let mut windows = HashSet::new();
            for &d in deps.iter().rev() {
                let Some(q) = self.all.get_mut(&d) else { continue };
                if q.completed {
                    continue;
                }
                if lost {
                    q.lost = true;
                } else if q.mode.is_composed() && !windows.insert(q.hwnd) {
                    // Several pictures of one window: only the newest made it.
                    q.outcome = Outcome::Dropped;
                    q.shown = 0;
                } else if q.outcome != Outcome::Dropped {
                    q.outcome = outcome;
                    q.shown = shown;
                }
            }
            for &d in deps.iter().rev() {
                if self.all.get(&d).is_some_and(|q| !q.completed) {
                    self.complete(d);
                }
            }
        }
        if outcome == Outcome::Shown {
            // Anything older on the same swap chain is over as well.
            let older: Vec<Id> = self
                .by_pid
                .get(&pid)
                .map(|m| m.keys().take_while(|k| k.0 < start).map(|k| k.1).collect())
                .unwrap_or_default();
            for o in older {
                let Some(q) = self.all.get_mut(&o) else { continue };
                if q.swapchain == chain && !q.completed {
                    q.lost |= lost;
                    self.complete(o);
                }
            }
        }
        self.untrack(id);
        self.finished.push_back(id);
        self.release();
    }

    /// Hands out finished frames in order, holding back while one still waits for its call to end.
    fn release(&mut self) {
        while let Some(&id) = self.finished.front() {
            match self.all.get(&id) {
                Some(p) if p.wait_stop && self.finished.len() < 64 => break,
                _ => {}
            }
            self.finished.pop_front();
            if let Some(p) = self.all.remove(&id) {
                if self.by_thread.get(&p.tid) == Some(&id) {
                    self.by_thread.remove(&p.tid);
                }
                self.done.push_back(p);
            }
        }
    }

    /// Frames that were still on their way when the recording ended. Where they went is not known.
    pub fn unfinished(&mut self, pid: u32) -> Vec<Present> {
        let mine = self.all.drain().map(|(_, p)| p).filter(|p| p.pid == pid && !p.failed);
        mine.map(|p| Present { lost: true, ..p }).collect()
    }
}
