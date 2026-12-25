//! What the processor, memory, disks and drivers were doing, and for whom.
//!
//! Windows reports every switch from one thread to another. From that follows exactly which
//! program ran on which core at any moment, and what a stalled game was waiting for.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use fd_core::intervals::Spans;
use fd_core::model::*;

use super::gpu::{Engine, GpuTracker};
use super::trail::{Input, Kind, Source, Wait, Who};
use crate::etw::providers::kernel;
use crate::etw::schema::Ev;
use crate::util::{FastMap, qpc_freq, trim_front};

#[derive(Clone, Copy)]
struct Run {
    start: i64,
    end: i64,
    tid: u32,
    pid: u32,
    cpu: u16,
}

#[derive(Clone, Copy)]
struct Dpc {
    start: i64,
    end: i64,
    routine: u64,
    cpu: u16,
}

#[derive(Clone, Copy)]
struct Fault {
    start: i64,
    end: i64,
    tid: u32,
    bytes: u32,
    file: u64,
}

#[derive(Clone, Copy)]
struct Io {
    start: i64,
    end: i64,
    pid: u32,
    bytes: u32,
    file: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    t: i64,
    tid: u32,
    ip: u64,
}

#[derive(Default, Clone, Copy)]
struct Cpu {
    tid: u32,
    pid: u32,
    since: i64,
}

#[derive(Default, Clone)]
struct Thread {
    pid: u32,
    name: String,
    /// Where its code begins. Tells which part of Windows a system thread belongs to.
    code: u64,
    /// When it last stopped running; 0 while it runs.
    off: i64,
    ready: i64,
    waker: u32,
    waker_pid: u32,
    waker_code: u64,
    wake_cpu: u16,
    reason: u8,
    by_driver: bool,
    /// Recent share of one core, 0 to 1.
    share: f32,
    last_present: i64,
    /// Start of the call that hands over a frame, while the thread is inside it.
    in_present: i64,
}

#[derive(Clone, Debug)]
pub struct Module {
    pub base: u64,
    pub end: u64,
    pub name: Arc<str>,
    pub path: String,
}

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub name: String,
    pub parent: u32,
}

impl Thread {
    /// The wait it is in, or has just come out of.
    fn wait(&self, tid: u32, ready: i64, to: i64) -> Wait {
        Wait {
            from: self.off,
            ready,
            to,
            tid,
            waker: self.waker,
            owner: self.waker_pid,
            code: self.waker_code,
            cpu: self.wake_cpu,
            reason: self.reason,
            by_driver: self.by_driver,
        }
    }
}

const KERNEL_SPACE: u64 = 0xffff_8000_0000_0000;
/// A thread matters for the frame rate when it uses at least this share of a core.
const MAIN_SHARE: f32 = 0.03;

pub struct Sched {
    pub target: u32,
    keep: i64,
    ms: f64,
    cpus: Vec<Cpu>,
    threads: FastMap<u32, Thread>,
    pub procs: FastMap<u32, Proc>,
    runs: VecDeque<Run>,
    waits: VecDeque<Wait>,
    dpcs: VecDeque<Dpc>,
    faults: VecDeque<Fault>,
    disks: VecDeque<Io>,
    samples: VecDeque<Sample>,
    /// Calls that handed over a frame: (thread, start, end).
    calls: VecDeque<(u32, i64, i64)>,
    shaders: VecDeque<(i64, i64)>,
    shader_open: FastMap<u32, i64>,
    shader_misses: VecDeque<(i64, u32)>,
    kernel_mods: Vec<Module>,
    pub game_mods: Vec<Module>,
    sorted: bool,
    /// Time of the newest event.
    newest: i64,
    /// Names of files, by the number disk events use for them.
    files: FastMap<u64, String>,
    wanted: HashSet<u64>,
    /// Programs that started: (time, process id, name).
    pub started: Vec<(i64, u32, String)>,
    pub ended: Vec<(i64, u32, String)>,
    pub game_gone: bool,
}

impl Sched {
    pub fn new(target: u32, keep_seconds: f64) -> Sched {
        let freq = qpc_freq() as f64;
        let mut s = Sched {
            target,
            keep: (keep_seconds * freq) as i64,
            ms: 1000.0 / freq,
            cpus: vec![Cpu::default(); std::thread::available_parallelism().map_or(64, |n| n.get()).max(64)],
            threads: FastMap::default(),
            procs: FastMap::default(),
            runs: VecDeque::new(),
            waits: VecDeque::new(),
            dpcs: VecDeque::new(),
            faults: VecDeque::new(),
            disks: VecDeque::new(),
            samples: VecDeque::new(),
            calls: VecDeque::new(),
            shaders: VecDeque::new(),
            shader_open: FastMap::default(),
            shader_misses: VecDeque::new(),
            kernel_mods: Vec::new(),
            game_mods: Vec::new(),
            sorted: false,
            newest: 0,
            files: FastMap::default(),
            wanted: HashSet::new(),
            started: Vec::new(),
            ended: Vec::new(),
            game_gone: false,
        };
        // Start from a snapshot, so that nothing is unnamed until the trace has described itself.
        let (threads, names) = crate::nt::thread_owners();
        for (tid, pid) in threads {
            s.threads.insert(tid, Thread { pid, ..Default::default() });
        }
        for (pid, name) in names {
            s.procs.insert(pid, Proc { name, parent: 0 });
        }
        s
    }

    fn to_ms(&self, ticks: i64) -> f32 {
        (ticks as f64 * self.ms) as f32
    }

    fn pid_of(&self, tid: u32) -> u32 {
        self.threads.get(&tid).map_or(0, |t| t.pid)
    }

    fn who(&self, w: &Wait) -> Who {
        match w.owner {
            0 => Who::Unknown,
            4 => match self.module_at(w.code).map(|m| &*m.name) {
                Some(n) if is_graphics_driver(n) => Who::Graphics,
                Some(n) if is_storage_driver(n) => Who::Storage,
                _ => Who::Program(4),
            },
            p if self.procs.get(&p).is_some_and(|x| x.name.eq_ignore_ascii_case("dwm.exe")) => Who::Compositor,
            p => Who::Program(p),
        }
    }

    pub fn note_present(&mut self, tid: u32, t: i64) {
        let th = self.threads.entry(tid).or_default();
        th.last_present = t;
        th.in_present = t;
    }

    pub fn present_done(&mut self, tid: u32, t: i64) {
        let target = self.target;
        let Some(th) = self.threads.get_mut(&tid).filter(|th| th.pid == target && th.in_present > 0) else { return };
        let start = std::mem::take(&mut th.in_present);
        if start < t {
            trim_front(&mut self.calls, |c| c.2 < t - self.keep);
            self.calls.push_back((tid, start, t));
        }
    }

    /// Handles one kernel event.
    pub fn event(&mut self, ev: &Ev) {
        let t = ev.time();
        self.newest = self.newest.max(t);
        match (ev.rec.EventHeader.ProviderId.data1, ev.opcode()) {
            (kernel::THREAD, 36) => self.switch(t, ev.cpu(), ev.u32_at(0), ev.u32_at(4), ev.u8_at(12), ev.u8_at(14)),
            (kernel::THREAD, 50) => self.make_ready(t, ev.cpu(), ev.u32_at(0), ev.u8_at(6) & 1 != 0),
            (kernel::THREAD, 1 | 3) => {
                let (pid, tid) = (ev.u32_at(0), ev.u32_at(4));
                if ev.opcode() == 1 {
                    self.thread_born(t, ev.cpu(), pid, tid);
                }
                let th = self.threads.entry(tid).or_default();
                th.pid = pid;
                th.code = ev.u64_at(48);
                if ev.data.len() > 74 {
                    th.name = ev.wstr_at(72);
                }
            }
            (kernel::THREAD, 72) => {
                let name = ev.wstr_at(8);
                self.threads.entry(ev.u32_at(4)).or_default().name = name;
            }
            (kernel::THREAD, 2) => {
                // Thread numbers are reused quickly; forget what we knew about this one.
                if let Some(th) = self.threads.get_mut(&ev.u32_at(4)) {
                    th.off = 0;
                    th.share = 0.0;
                    th.last_present = 0;
                }
            }
            (kernel::PERF, 46) => {
                let tid = ev.u32_at(8);
                if self.pid_of(tid) == self.target {
                    trim_front(&mut self.samples, |s| s.t < t - self.keep);
                    self.samples.push_back(Sample { t, tid, ip: ev.u64_at(0) });
                }
            }
            (kernel::PERF, 50 | 66..=69) => {
                let start = ev.u64_at(0) as i64;
                if start > 0 && start <= t && t - start < self.keep {
                    trim_front(&mut self.dpcs, |d| d.end < t - self.keep);
                    self.dpcs.push_back(Dpc { start, end: t, routine: ev.u64_at(8), cpu: ev.cpu() });
                }
            }
            (kernel::PAGE_FAULT, 32 | 115) => {
                let tid = ev.u32_at(32);
                if self.pid_of(tid) == self.target {
                    trim_front(&mut self.faults, |f| f.end < t - self.keep);
                    self.faults.push_back(Fault { start: ev.u64_at(0) as i64, end: t, tid, bytes: ev.u32_at(36), file: ev.u64_at(24) });
                }
            }
            (kernel::DISK, op @ (10 | 11)) => {
                let _ = op;
                trim_front(&mut self.disks, |d| d.end < t - self.keep);
                let pid = self.pid_of(ev.u32_at(48));
                let took = ev.u64_at(40) as i64;
                self.disks.push_back(Io { start: t - took.max(0), end: t, pid, bytes: ev.u32_at(8), file: ev.u64_at(24) });
            }
            (kernel::FILE, 0 | 32) => {
                let key = ev.u64_at(0);
                if self.files.len() < 400_000 {
                    self.files.insert(key, ev.wstr_at(8));
                }
            }
            // Comes when the recording ends: the names of all open files, far more than we need.
            (kernel::FILE, 36) => {
                let key = ev.u64_at(0);
                if self.wanted.contains(&key) {
                    self.files.insert(key, ev.wstr_at(8));
                }
            }
            (kernel::IMAGE, op @ (3 | 10)) => {
                let (base, size, pid) = (ev.u64_at(0), ev.u64_at(8), ev.u32_at(16));
                let in_kernel = base >= KERNEL_SPACE;
                if in_kernel || pid == self.target {
                    let path = ev.wstr_at(56);
                    let name: Arc<str> = path.rsplit('\\').next().unwrap_or("").to_ascii_lowercase().into();
                    let list = if in_kernel { &mut self.kernel_mods } else { &mut self.game_mods };
                    if op == 10 {
                        list.retain(|m| m.end <= base || m.base >= base + size);
                    }
                    if !list.iter().any(|m| m.base == base) {
                        list.push(Module { base, end: base + size, name, path });
                        self.sorted = false;
                    }
                }
            }
            (kernel::PROCESS, op @ (1 | 3)) => {
                let (pid, parent) = (ev.u32_at(8), ev.u32_at(12));
                // The name follows the owner's security id, whose length varies.
                let name = if ev.u32_at(36) == 0 {
                    ev.ascii_at(40)
                } else {
                    let sid = 36 + 2 * ev.ptr_size();
                    ev.ascii_at(sid + 8 + 4 * ev.u8_at(sid + 1) as usize)
                };
                if op == 1 {
                    self.started.push((t, pid, name.clone()));
                }
                let p = self.procs.entry(pid).or_default();
                p.parent = parent;
                // The snapshot has the full name; the event cuts it at 14 letters on some versions.
                if op == 1 || p.name.is_empty() {
                    p.name = name;
                }
            }
            (kernel::PROCESS, 2) => {
                let pid = ev.u32_at(8);
                if pid == self.target {
                    self.game_gone = true;
                }
                let name = self.name_of(pid);
                self.ended.push((t, pid, name));
            }
            _ => {}
        }
    }

    /// From here on the new thread wants to run, thanks to the thread that made it.
    fn thread_born(&mut self, t: i64, cpu: u16, pid: u32, tid: u32) {
        let waker = self.cpus.get(cpu as usize).map_or(0, |c| c.tid);
        let waker_pid = self.pid_of(waker);
        self.threads.insert(tid, Thread { pid, off: t, ready: t, waker, waker_pid, wake_cpu: cpu, ..Default::default() });
    }

    fn switch(&mut self, t: i64, cpu: u16, new: u32, old: u32, reason: u8, state: u8) {
        let new_pid = if new == 0 { 0 } else { self.pid_of(new) };
        let Some(c) = self.cpus.get_mut(cpu as usize) else { return };
        let was = std::mem::replace(c, Cpu { tid: new, pid: new_pid, since: t });
        // Thread 0 is the idle loop. If the trace lost an event the threads will not match; skip then.
        if was.tid != 0 && was.tid == old && was.since > 0 && t > was.since {
            trim_front(&mut self.runs, |r| r.end < t - self.keep);
            self.runs.push_back(Run { start: was.since, end: t, tid: was.tid, pid: was.pid, cpu });
        }
        if old != 0
            && was.pid == self.target
            && was.tid == old
            && let Some(th) = self.threads.get_mut(&old)
        {
            th.off = t;
            th.reason = reason;
            // Still able to run, it only had to give up its core.
            let pushed_out = matches!(state, 1 | 3 | 7);
            th.ready = if pushed_out { t } else { 0 };
            (th.waker, th.waker_pid, th.waker_code) = (0, 0, 0);
            th.by_driver = false;
        }
        if new_pid == self.target
            && new != 0
            && let Some(th) = self.threads.get_mut(&new)
        {
            if th.off != 0 && th.off < t {
                let ready = if th.ready != 0 { th.ready } else { t };
                let w = th.wait(new, ready, t);
                trim_front(&mut self.waits, |w| w.to < t - self.keep);
                self.waits.push_back(w);
            }
            th.off = 0;
            th.ready = 0;
        }
    }

    fn make_ready(&mut self, t: i64, cpu: u16, tid: u32, by_driver: bool) {
        let waker = self.cpus.get(cpu as usize).map_or(0, |c| c.tid);
        let from = |s: &Sched| s.threads.get(&waker).filter(|_| waker != 0).map_or((0, 0), |w| (w.pid, w.code));
        if self.threads.get(&tid).is_some_and(|th| th.pid == self.target && th.off != 0 && th.ready == 0) {
            let (pid, code) = from(self);
            let th = self.threads.get_mut(&tid).unwrap();
            th.ready = t;
            (th.waker, th.waker_pid, th.waker_code) = (waker, pid, code);
            th.wake_cpu = cpu;
            th.by_driver = by_driver;
        }
    }

    pub fn shader_start(&mut self, tid: u32, t: i64) {
        self.shader_open.insert(tid, t);
    }

    pub fn shader_stop(&mut self, tid: u32, t: i64) {
        if let Some(s) = self.shader_open.remove(&tid) {
            trim_front(&mut self.shaders, |x| x.1 < t - self.keep);
            self.shaders.push_back((s, t));
        }
    }

    pub fn shader_missed(&mut self, t: i64, n: u32) {
        trim_front(&mut self.shader_misses, |x| x.0 < t - self.keep);
        self.shader_misses.push_back((t, n));
    }

    pub fn name_of(&self, pid: u32) -> String {
        match pid {
            0 => "Windows".into(),
            4 => "System".into(),
            _ => self.procs.get(&pid).map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("process {pid}")),
        }
    }

    fn sort_modules(&mut self) {
        if !self.sorted {
            self.kernel_mods.sort_by_key(|m| m.base);
            self.game_mods.sort_by_key(|m| m.base);
            self.sorted = true;
        }
    }

    fn module_at(&self, ip: u64) -> Option<&Module> {
        let list = if ip >= KERNEL_SPACE { &self.kernel_mods } else { &self.game_mods };
        let i = list.partition_point(|m| m.base <= ip);
        list.get(i.checked_sub(1)?).filter(|m| ip < m.end)
    }

    pub fn driver_names(&self) -> impl Iterator<Item = &str> {
        self.kernel_mods.iter().map(|m| &*m.name)
    }

    /// Updates how busy each of the game's threads has been lately. Call once per second.
    pub fn refresh_shares(&mut self, lo: i64, hi: i64) {
        let mut sums: FastMap<u32, i64> = FastMap::default();
        for r in self.runs.iter().rev().take_while(|r| r.end > lo).filter(|r| r.pid == self.target) {
            *sums.entry(r.tid).or_default() += r.end.min(hi) - r.start.max(lo);
        }
        let len = (hi - lo).max(1) as f32;
        let target = self.target;
        for (tid, th) in self.threads.iter_mut().filter(|(_, th)| th.pid == target) {
            let now = sums.get(tid).copied().unwrap_or(0).max(0) as f32 / len;
            th.share = if th.share == 0.0 { now } else { th.share * 0.5 + now * 0.5 };
        }
    }

    /// Adds up everything that happened between `lo` and `hi`. With `screen`, `hi` is the moment a
    /// picture appeared, not the moment the game handed a frame over.
    pub fn breakdown(&mut self, lo: i64, hi: i64, gpu: &GpuTracker, detail: bool, screen: bool) -> Breakdown {
        self.sort_modules();
        let game = self.target;
        let len = hi - lo;
        let cut = |a: i64, b: i64| (b.min(hi) - a.max(lo)).max(0);
        let mut out = Breakdown { len_ms: self.to_ms(len), ..Default::default() };
        if len <= 0 {
            return out;
        }

        // ----- processor -----
        let open_runs = self.cpus.iter().enumerate().filter(|(_, c)| c.tid != 0 && c.since > 0 && c.since < hi).map(|(i, c)| Run {
            start: c.since,
            end: hi,
            tid: c.tid,
            pid: c.pid,
            cpu: i as u16,
        });
        let mut mine: Vec<Run> = Vec::new();
        let mut lanes: FastMap<u32, Vec<(i64, i64)>> = FastMap::default();
        let mut per_thread: FastMap<u32, i64> = FastMap::default();
        let mut others: FastMap<u32, i64> = FastMap::default();
        for r in self.runs.iter().rev().take_while(|r| r.end > lo).filter(|r| r.start < hi).copied().chain(open_runs) {
            let l = cut(r.start, r.end);
            if r.pid == game {
                *per_thread.entry(r.tid).or_default() += l;
                mine.push(r);
            } else {
                *others.entry(r.pid).or_default() += l;
            }
        }
        out.game_cpu_ms = self.to_ms(per_thread.values().sum());
        out.other_cpu_ms = self.to_ms(others.values().sum());
        for r in &mine {
            lanes.entry(r.tid).or_default().push((r.start, r.end));
        }
        lanes.values_mut().for_each(|v| v.sort_unstable());

        // The threads that make frames: busy lately, busy now, or the one handing frames over.
        let recent = hi - (2000.0 / self.ms) as i64;
        let main: HashSet<u32> = self
            .threads
            .iter()
            .filter(|(tid, th)| {
                th.pid == game
                    && (th.share >= MAIN_SHARE || th.last_present > recent || per_thread.get(tid).is_some_and(|r| *r * 10 >= len))
            })
            .map(|(tid, _)| *tid)
            .collect();
        let cpu = Spans::new(mine.iter().filter(|r| main.contains(&r.tid)).map(|r| (r.start, r.end)), lo, hi);
        out.cpu_ms = self.to_ms(cpu.total());

        // ----- waiting -----
        let open_waits = self
            .threads
            .iter()
            .filter(|(_, th)| th.pid == game && th.off != 0 && th.off < hi)
            .map(|(tid, th)| th.wait(*tid, if th.ready != 0 { th.ready.min(hi) } else { hi }, hi));
        let waits: Vec<Wait> = self
            .waits
            .iter()
            .rev()
            .take_while(|w| w.to > lo)
            .filter(|w| w.from < hi)
            .copied()
            .chain(open_waits)
            .collect();
        let starved = Spans::new(waits.iter().filter(|w| main.contains(&w.tid)).map(|w| (w.ready, w.to)), lo, hi).minus(&cpu);
        out.starved_ms = self.to_ms(starved.total());

        // ----- memory read back from disk -----
        let faults: Vec<Fault> = self.faults.iter().rev().take_while(|f| f.end > lo).filter(|f| f.start < hi).copied().collect();
        let paging = Spans::new(faults.iter().filter(|f| main.contains(&f.tid)).map(|f| (f.start, f.end)), lo, hi);
        out.paging_ms = self.to_ms(paging.total());
        out.page_reads = faults.len() as u32;

        // ----- graphics card -----
        let card = gpu.main_adapter(game);
        let mut g_mine = Vec::new();
        let mut g_other = Vec::new();
        let mut done = Vec::new();
        let mut g_by: FastMap<u32, i64> = FastMap::default();
        for s in gpu.window(lo, hi).filter(|s| s.engine == Engine::Render && (card.is_none() || card == Some(s.adapter))) {
            if s.pid == game {
                g_mine.push((s.start, s.end));
                done.push(s.end);
            } else {
                g_other.push((s.start, s.end));
                *g_by.entry(s.pid).or_default() += cut(s.start, s.end);
            }
        }
        let g_mine = Spans::new(g_mine, lo, hi);
        let g_other = Spans::new(g_other, lo, hi);
        out.gpu_ms = self.to_ms(g_mine.total());
        out.gpu_other_ms = self.to_ms(g_other.total());

        // Some graphics drivers do not sleep while the card catches up. They stay in the call that
        // hands over a frame and keep asking whether the card is done. That is no work of the game.
        let mut asking: FastMap<u32, Vec<(i64, i64)>> = FastMap::default();
        done.sort_unstable();
        if g_mine.total() * 10 >= len * 9 {
            let tenth_ms = (0.1 / self.ms) as i64;
            let steady = g_mine.bridged(tenth_ms * 2);
            for (tid, a, b) in self.calls.iter().rev().take_while(|c| c.2 > lo).filter(|c| c.1 < hi && c.2 - c.1 > tenth_ms * 2) {
                let near = done.get(done.partition_point(|d| *d < b - tenth_ms * 3)).is_some_and(|d| *d <= b + tenth_ms);
                if near && steady.at(*b, tenth_ms * 3).is_some_and(|s| s.0 <= (*a).max(lo) + (b - a) / 10) {
                    asking.entry(*tid).or_default().push((*a, *b));
                }
            }
            asking.values_mut().for_each(|v| v.sort_unstable());
        }
        let busiest = per_thread.iter().map(|(tid, run)| {
            let idle = asking.get(tid).zip(lanes.get(tid)).map_or(0, |(calls, runs)| {
                Spans::new(calls.iter().copied(), lo, hi).intersect(&Spans::new(runs.iter().copied(), lo, hi)).total()
            });
            run - idle
        });
        out.top_thread_ms = self.to_ms(busiest.max().unwrap_or(0));

        // ----- disk -----
        let mut game_io = Vec::new();
        let mut disk_by: FastMap<u32, i64> = FastMap::default();
        let mut files: FastMap<u64, FileUse> = FastMap::default();
        for d in self.disks.iter().rev().take_while(|d| d.end > lo).filter(|d| d.start < hi) {
            let mb = d.bytes as f32 / 1_048_576.0;
            if d.pid == game {
                game_io.push((d.start, d.end));
                out.disk_mb += mb;
                out.disk_max_ms = out.disk_max_ms.max(self.to_ms(d.end - d.start));
                let f = files.entry(d.file).or_default();
                f.mb += mb;
                f.count += 1;
                f.max_ms = f.max_ms.max(self.to_ms(d.end - d.start));
            } else {
                out.other_disk_mb += mb;
                *disk_by.entry(d.pid).or_default() += d.bytes as i64;
            }
        }
        for f in &faults {
            let u = files.entry(f.file).or_default();
            if u.count == 0 {
                u.mb += f.bytes as f32 / 1_048_576.0;
                u.count += 1;
            }
            u.max_ms = u.max_ms.max(self.to_ms(f.end - f.start));
        }
        let disk = Spans::new(game_io, lo, hi);
        out.disk_ms = self.to_ms(disk.total());
        out.disk_wait_ms = self.to_ms(disk.minus(&cpu).minus(&g_mine).total());

        // ----- shaders -----
        let open_shaders = self.shader_open.values().filter(|s| **s < hi).map(|s| (*s, hi));
        let shaders = Spans::new(self.shaders.iter().rev().take_while(|s| s.1 > lo).copied().chain(open_shaders), lo, hi);
        out.shader_ms = self.to_ms(shaders.total());
        out.shader_misses = self.shader_misses.iter().rev().take_while(|s| s.0 > lo).filter(|s| s.0 <= hi).map(|s| s.1).sum();

        // ----- drivers -----
        let mut by_driver: FastMap<&str, DriverUse> = FastMap::default();
        let mut on_cpu: FastMap<u16, Vec<(i64, i64)>> = FastMap::default();
        for d in self.dpcs.iter().rev().take_while(|d| d.end > lo).filter(|d| d.start < hi) {
            let l = self.to_ms(cut(d.start, d.end));
            let u = by_driver.entry(self.module_at(d.routine).map_or("unknown driver", |m| &m.name)).or_default();
            u.total_ms += l;
            u.max_ms = u.max_ms.max(l);
            u.count += 1;
            on_cpu.entry(d.cpu).or_default().push((d.start, d.end));
        }
        let mut stolen = 0;
        for (c, spans) in on_cpu {
            let ours = Spans::new(mine.iter().filter(|r| r.cpu == c && main.contains(&r.tid)).map(|r| (r.start, r.end)), lo, hi);
            if !ours.is_empty() {
                stolen += Spans::new(spans, lo, hi).intersect(&ours).total();
            }
        }
        out.driver_ms = self.to_ms(stolen);

        let known = g_mine.union(&cpu).union(&starved).union(&paging).union(&disk).union(&shaders);
        out.idle_ms = self.to_ms(Spans::whole(lo, hi).minus(&known).total());

        // ----- the trail -----
        let presenter = self.threads.iter().filter(|(_, th)| th.pid == game && th.last_present > lo).max_by_key(|(_, th)| th.last_present);
        if let Some((presenter, th)) = presenter {
            let end = if screen { hi } else { th.last_present.min(hi) };
            let calls = asking.get(presenter).map_or(&[][..], |v| &v[..]);
            out.trail = self.trail(lo, end, screen, *presenter, &lanes, &waits, &faults, &g_mine, &done, &g_other, &disk, calls, if detail { 12 } else { 6 });
        }

        // ----- who and where -----
        out.others = self.top_shares(&others, if detail { 8 } else { 4 });
        out.gpu_others = self.top_shares(&g_by, 4);
        out.disk_others = self.top_shares(&disk_by, 4);
        for d in &mut out.disk_others {
            // Bytes went in where the helper expects clock ticks.
            d.ms = (d.ms as f64 / self.ms / 1_048_576.0) as f32;
        }
        let mut drivers: Vec<DriverUse> = by_driver.into_iter().map(|(n, d)| DriverUse { name: n.to_string(), ..d }).collect();
        drivers.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
        drivers.truncate(if detail { 8 } else { 4 });
        out.drivers = drivers;
        if !detail {
            return out;
        }

        let mut list: Vec<u32> = main.into_iter().collect();
        list.sort_by_key(|tid| std::cmp::Reverse(per_thread.get(tid).copied().unwrap_or(0)));
        list.truncate(8);
        for tid in &list {
            let mut u = ThreadUse {
                tid: *tid,
                name: self.threads.get(tid).map(|t| t.name.clone()).unwrap_or_default(),
                run_ms: self.to_ms(per_thread.get(tid).copied().unwrap_or(0)),
                ..Default::default()
            };
            let mut longest: Option<Wait> = None;
            let mut ready = 0;
            for w in waits.iter().filter(|w| w.tid == *tid) {
                ready += cut(w.ready, w.to);
                if longest.is_none_or(|l| cut(w.from, w.ready) > cut(l.from, l.ready)) {
                    longest = Some(*w);
                }
            }
            u.ready_ms = self.to_ms(ready);
            if let Some(w) = longest {
                u.longest_wait_ms = self.to_ms(w.ready - w.from);
                u.wait = wait_kind(w.reason);
                let by = w.owner;
                u.woken_by = if w.by_driver {
                    "a driver".into()
                } else if by == game || w.waker == 0 {
                    String::new()
                } else {
                    self.name_of(by)
                };
            }
            out.threads.push(u);
        }

        let tids: HashSet<u32> = list.iter().copied().collect();
        let mut mods: FastMap<&str, u32> = FastMap::default();
        let mut n = 0u32;
        for s in self.samples.iter().rev().take_while(|s| s.t > lo).filter(|s| s.t <= hi && tids.contains(&s.tid)) {
            *mods.entry(self.module_name(s.ip)).or_default() += 1;
            n += 1;
        }
        if n > 0 {
            let run: i64 = list.iter().filter_map(|t| per_thread.get(t)).sum();
            let mut v: Vec<Share> =
                mods.into_iter().map(|(name, c)| Share { name: name.into(), ms: self.to_ms(run) * c as f32 / n as f32 }).collect();
            v.sort_by(|a, b| b.ms.total_cmp(&a.ms));
            v.truncate(8);
            out.modules = v;
        }

        let mut f: Vec<(u64, FileUse)> = files.into_iter().filter(|(k, _)| *k != 0).collect();
        f.sort_by(|a, b| b.1.max_ms.total_cmp(&a.1.max_ms));
        f.truncate(5);
        for (key, mut u) in f {
            self.wanted.insert(key);
            u.path = format!("#{key:x}");
            out.files.push(u);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn trail(
        &self,
        lo: i64,
        hi: i64,
        screen: bool,
        presenter: u32,
        runs: &FastMap<u32, Vec<(i64, i64)>>,
        waits: &[Wait],
        faults: &[Fault],
        gpu: &Spans,
        done: &[i64],
        gpu_other: &Spans,
        disk: &Spans,
        asking: &[(i64, i64)],
        n: usize,
    ) -> Trail {
        let tenth_ms = (0.1 / self.ms) as i64;
        let mut by_thread: FastMap<u32, Vec<Wait>> = FastMap::default();
        for w in waits {
            by_thread.entry(w.tid).or_default().push(*w);
        }
        by_thread.values_mut().for_each(|v| v.sort_unstable_by_key(|w| w.from));
        let mut stuck: FastMap<u32, Vec<(i64, i64)>> = FastMap::default();
        for f in faults {
            stuck.entry(f.tid).or_default().push((f.start, f.end));
        }
        stuck.values_mut().for_each(|v| v.sort_unstable());
        let mut dpcs: FastMap<u16, Vec<Dpc>> = FastMap::default();
        for d in self.dpcs.iter().rev().take_while(|d| d.end > lo) {
            dpcs.entry(d.cpu).or_default().push(*d);
        }
        dpcs.values_mut().for_each(|v| v.reverse());
        // Threads wake up inside the driver routine that has the news, so that routine tells what it was.
        let source = |cpu: u16, t: i64| -> Source {
            let list = dpcs.get(&cpu).map_or(&[][..], |v| &v[..]);
            // An interrupt that came in between ends first, and may have begun after the wake-up.
            let around = list[list.partition_point(|d| d.end < t)..].iter().take(200).find(|d| d.start <= t);
            let Some(d) = around else { return if self.newest - t < tenth_ms * 20 { Source::Unknown } else { Source::Timer } };
            match self.module_at(d.routine).map(|m| &*m.name) {
                None | Some("ntoskrnl.exe" | "hal.dll" | "ntkrnlmp.exe") => Source::Timer,
                Some(n) if is_graphics_driver(n) => Source::Graphics,
                Some(n) if is_storage_driver(n) => Source::Storage,
                Some(_) => Source::Driver(d.routine),
            }
        };
        let segs = Input {
            lo,
            hi,
            screen,
            presenter,
            runs,
            waits: &by_thread,
            faults: &stuck,
            gpu: &gpu.bridged(tenth_ms * 2),
            done,
            gpu_other: &gpu_other.bridged(tenth_ms * 2),
            disk,
            asking,
            source: &source,
            who: &|w| self.who(w),
            slack: tenth_ms * 3,
        }
        .walk();

        let mut out = Trail { len_ms: self.to_ms(hi - lo), ..Default::default() };
        let mut threads: FastMap<u32, i64> = FastMap::default();
        let mut others: FastMap<String, i64> = FastMap::default();
        let mut code: FastMap<u32, Vec<(i64, i64)>> = FastMap::default();
        for s in &segs {
            let l = s.to - s.from;
            let ms = self.to_ms(l);
            match s.kind {
                Kind::Run(t) => {
                    out.run_ms += ms;
                    *threads.entry(t).or_default() += l;
                    code.entry(t).or_default().push((s.from, s.to));
                }
                Kind::Starved(_) => out.starved_ms += ms,
                Kind::Gpu => out.gpu_ms += ms,
                Kind::GpuOther => out.gpu_other_ms += ms,
                Kind::Disk => out.disk_ms += ms,
                Kind::Paging => out.paging_ms += ms,
                Kind::Pause => out.pause_ms += ms,
                Kind::Unknown => out.unknown_ms += ms,
                Kind::Program(pid) => {
                    out.other_ms += ms;
                    *others.entry(self.name_of(pid)).or_default() += l;
                }
                Kind::Driver(r) => {
                    out.other_ms += ms;
                    *others.entry(self.module_at(r).map_or("a driver".into(), |m| m.name.to_string())).or_default() += l;
                }
            }
        }
        let top = |v: FastMap<String, i64>, n: usize| {
            let mut v: Vec<Share> = v.into_iter().map(|(name, l)| Share { name, ms: self.to_ms(l) }).collect();
            v.sort_by(|a, b| b.ms.total_cmp(&a.ms));
            v.truncate(n);
            v
        };
        let mut named: FastMap<String, i64> = FastMap::default();
        for (tid, l) in threads {
            let name = self.threads.get(&tid).map(|t| t.name.as_str()).filter(|n| !n.is_empty()).map_or(format!("thread {tid}"), str::to_string);
            *named.entry(name).or_default() += l;
        }
        out.threads = top(named, n);
        out.others = top(others, n);

        // The processor is asked a thousand times a second where it is; count the answers on the trail.
        let mut mods: FastMap<String, i64> = FastMap::default();
        let mut hits = 0;
        for s in self.samples.iter().rev().take_while(|s| s.t > lo).filter(|s| s.t <= hi) {
            let Some(v) = code.get(&s.tid) else { continue };
            let i = v.partition_point(|r| r.1 < s.t);
            if v.get(i).is_some_and(|r| r.0 <= s.t) {
                *mods.entry(self.module_name(s.ip).to_string()).or_default() += 1;
                hits += 1;
            }
        }
        if hits > 0 {
            let run: i64 = code.values().flatten().map(|r| r.1 - r.0).sum();
            out.modules = top(mods.into_iter().map(|(name, c)| (name, run * c / hits)).collect(), n);
        }
        out
    }

    fn module_name(&self, ip: u64) -> &str {
        match self.module_at(ip) {
            Some(m) => &m.name,
            None if ip >= KERNEL_SPACE => "windows kernel",
            None => "generated code",
        }
    }

    fn top_shares(&self, by_pid: &FastMap<u32, i64>, n: usize) -> Vec<Share> {
        let mut by_name: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
        for (pid, t) in by_pid {
            *by_name.entry(self.name_of(*pid)).or_default() += t;
        }
        let mut v: Vec<Share> = by_name.into_iter().map(|(name, t)| Share { name, ms: self.to_ms(t) }).filter(|s| s.ms > 0.0005).collect();
        v.sort_by(|a, b| b.ms.total_cmp(&a.ms));
        v.truncate(n);
        v
    }

    /// Puts real names where a breakdown only had file numbers. Works fully after the trace ended.
    pub fn name_files(&self, b: &mut Breakdown) {
        for f in &mut b.files {
            if let Some(key) = f.path.strip_prefix('#').and_then(|h| u64::from_str_radix(h, 16).ok()) {
                f.path = self.files.get(&key).map(|p| crate::nt::nt_to_dos(p)).unwrap_or_default();
            }
        }
        b.files.retain(|f| !f.path.is_empty());
    }
}

fn is_graphics_driver(n: &str) -> bool {
    n.starts_with("dxg") || n.starts_with("nvlddmkm") || n.starts_with("amdkmdag") || n.starts_with("atikmdag") || n.starts_with("igdkmd") || n == "watchdog.sys"
}

fn is_storage_driver(n: &str) -> bool {
    const NAMES: [&str; 12] =
        ["storport", "stornvme", "storahci", "iastor", "disk.sys", "classpnp", "partmgr", "volmgr", "nvme", "rcraid", "ahcix", "usbstor"];
    NAMES.iter().any(|p| n.starts_with(p)) || n.contains("raid")
}

/// Windows' reason codes for a waiting thread, in our own words.
fn wait_kind(reason: u8) -> WaitKind {
    match reason {
        4 | 11 => WaitKind::Sleep,
        1 | 2 | 8 | 9 | 18 | 19 | 39 => WaitKind::PageIn,
        5 | 12 => WaitKind::Suspended,
        6 | 13 | 15 | 16 | 17 | 21 | 37 => WaitKind::Signal,
        0 | 7 | 26 | 27 | 28 | 29 | 34 | 35 | 36 => WaitKind::Kernel,
        _ => WaitKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Numbers no real program has.
    const GAME: u32 = 77_000_001;
    const MAIN: u32 = 77_000_101;
    const WORKER: u32 = 77_000_102;
    const OTHER: u32 = 77_000_201;
    const DXGKRNL: u64 = KERNEL_SPACE + 0x10_0000;
    const NTOS: u64 = KERNEL_SPACE + 0x20_0000;

    /// A small PC whose events are written by hand, with times in milliseconds.
    struct Pc {
        s: Sched,
        g: GpuTracker,
        ms: f64,
        packets: u32,
    }

    impl Pc {
        fn new() -> Pc {
            let mut s = Sched::new(GAME, 8.0);
            for (tid, pid) in [(MAIN, GAME), (OTHER, 77_000_002)] {
                s.threads.insert(tid, Thread { pid, ..Default::default() });
            }
            s.procs.insert(77_000_002, Proc { name: "other.exe".into(), parent: 0 });
            for (base, name) in [(DXGKRNL, "dxgkrnl.sys"), (NTOS, "ntoskrnl.exe")] {
                s.kernel_mods.push(Module { base, end: base + 0x1000, name: name.into(), path: String::new() });
            }
            let mut g = GpuTracker::default();
            g.keep = 8 * qpc_freq();
            g.device(1, 100);
            g.engine_type(100, 0, 1);
            g.context(10, 1, 0, GAME);
            Pc { s, g, ms: qpc_freq() as f64 / 1000.0, packets: 0 }
        }
        /// The clock starts at one second, so that 0 is a usable time.
        fn at(&self, ms: f64) -> i64 {
            qpc_freq() + (ms * self.ms) as i64
        }
        fn switch(&mut self, ms: f64, cpu: u16, new: u32, old: u32) {
            self.s.switch(self.at(ms), cpu, new, old, 6, 5);
        }
        fn driver(&mut self, from: f64, to: f64, cpu: u16, routine: u64) {
            let (start, end) = (self.at(from), self.at(to));
            self.s.dpcs.push_back(Dpc { start, end, routine, cpu });
        }
        fn card(&mut self, from: f64, to: f64) {
            self.packets += 1;
            self.g.dma_start(10, self.packets, self.at(from));
            self.g.dma_done(10, self.packets, self.at(to));
        }
        fn frame(&mut self, from: f64, to: f64) -> Breakdown {
            self.s.note_present(MAIN, self.at(to));
            self.s.breakdown(self.at(from), self.at(to), &self.g, true, false)
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.02
    }

    #[test]
    fn finds_the_routine_that_woke_the_thread() {
        // The graphics driver's routine wakes the thread at 9.0. A short interrupt comes in between
        // and is logged first.
        let mut p = Pc::new();
        p.card(1.0, 8.98);
        p.switch(0.0, 0, MAIN, 0);
        p.switch(2.0, 0, 0, MAIN);
        p.driver(9.05, 9.10, 1, NTOS);
        p.driver(8.95, 9.30, 1, DXGKRNL);
        p.s.make_ready(p.at(9.0), 1, MAIN, true);
        p.switch(9.0, 0, MAIN, 0);
        let b = p.frame(0.0, 10.0);
        assert!(near(b.trail.gpu_ms, 8.0) && near(b.trail.run_ms, 2.0) && b.trail.pause_ms == 0.0, "{:?}", b.trail);
    }

    #[test]
    fn a_new_thread_that_gets_no_core_is_starved() {
        let mut p = Pc::new();
        p.switch(0.0, 0, MAIN, 0);
        p.s.thread_born(p.at(2.0), 0, GAME, WORKER);
        p.switch(3.0, 0, 0, MAIN);
        p.switch(6.0, 1, WORKER, 0);
        p.s.make_ready(p.at(8.0), 1, MAIN, false);
        p.switch(8.0, 0, MAIN, 0);
        p.switch(8.01, 1, 0, WORKER);
        // The worker is gone and its number belongs to another program now.
        p.s.threads.insert(WORKER, Thread { pid: 77_000_002, ..Default::default() });
        let b = p.frame(0.0, 10.0);
        assert!(near(b.trail.starved_ms, 4.0) && near(b.trail.run_ms, 6.0) && b.trail.other_ms == 0.0, "{:?}", b.trail);
    }

    #[test]
    fn remembers_whose_thread_ended_the_wait() {
        let mut p = Pc::new();
        p.switch(0.0, 0, MAIN, 0);
        p.switch(2.0, 0, 0, MAIN);
        p.switch(3.0, 1, OTHER, 0);
        p.s.make_ready(p.at(8.0), 1, MAIN, false);
        p.switch(8.0, 0, MAIN, 0);
        p.s.threads.get_mut(&OTHER).unwrap().pid = 77_000_003;
        let b = p.frame(0.0, 10.0);
        assert!(near(b.trail.other_ms, 6.0), "{:?}", b.trail);
        assert_eq!(b.trail.others[0].name, "other.exe");
    }

    #[test]
    fn a_driver_that_keeps_asking_is_not_work() {
        // The call that hands over the previous frame lasts until the card is done, without any sleep.
        let mut p = Pc::new();
        p.switch(0.0, 0, MAIN, 0);
        p.card(-1.0, 7.0);
        p.card(5.0, 10.5);
        p.s.note_present(MAIN, p.at(0.0));
        p.s.present_done(MAIN, p.at(7.05));
        let b = p.frame(0.0, 10.0);
        assert!(near(b.trail.gpu_ms, 7.05) && near(b.trail.run_ms, 2.95), "{:?}", b.trail);
        assert!(near(b.top_thread_ms, 2.95), "{}", b.top_thread_ms);
        // With an idle card the same call is the driver's own work.
        let mut p = Pc::new();
        p.switch(0.0, 0, MAIN, 0);
        p.card(5.0, 7.0);
        p.s.note_present(MAIN, p.at(0.0));
        p.s.present_done(MAIN, p.at(7.05));
        let b = p.frame(0.0, 10.0);
        assert!(near(b.trail.run_ms, 10.0) && near(b.top_thread_ms, 10.0), "{:?}", b.trail);
    }
}
