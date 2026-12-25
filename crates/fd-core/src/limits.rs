//! What held the frame rate back, second by second and overall.

use serde::{Deserialize, Serialize};

use crate::model::*;
use crate::programs::{ModuleRole, module};
use crate::stats::{mean, median};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Limit {
    /// The graphics card is fully used.
    Gpu,
    /// One busy thread of the game sets the pace.
    Cpu,
    /// Every core is busy, mostly with the game.
    CpuAll,
    /// Other programs take the processor away from the game.
    Background,
    /// A frame limit or VSync holds the rate on purpose.
    Cap,
    Disk,
    /// RAM is full and Windows has to fetch memory back from disk.
    Memory,
    /// The game waits for itself, for another program or for a driver.
    Waiting,
}

impl Limit {
    pub fn label(self) -> &'static str {
        match self {
            Limit::Gpu => "Graphics card",
            Limit::Cpu => "Processor (one core)",
            Limit::CpuAll => "Processor (all cores)",
            Limit::Background => "Other programs",
            Limit::Cap => "Frame limit",
            Limit::Disk => "Disk",
            Limit::Memory => "Memory",
            Limit::Waiting => "Waiting",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Moment {
    pub t: f64,
    pub fps: f32,
    /// None while loading, frozen, or away from the game.
    pub limit: Option<Limit>,
}

/// Where a frame limit most likely comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CapKind {
    /// VSync at the screen's full rate.
    VSync,
    /// VSync showing each picture for several refreshes, because frames were slightly too slow.
    VSyncStep(u32),
    /// VSync, with the screen refreshing at some other pace, for example that of another window.
    VSyncOther,
    /// The screen's full rate, although the game did not ask for VSync: the graphics driver does, or
    /// Windows shows the pictures of a game in a window one after the other.
    Screen,
    /// Just under the refresh rate, as NVIDIA Reflex and similar do for G-SYNC and FreeSync.
    VariableRefresh,
    /// A limiter: in the game, in the driver, or a tool.
    Limiter,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cap {
    pub fps: f32,
    pub kind: CapKind,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub moments: Vec<Moment>,
    /// Shares of the time, largest first.
    pub shares: Vec<(Limit, f32)>,
    pub cap: Option<Cap>,
    /// What the graphics card and the processor could each reach without the other. 0 = unknown.
    pub gpu_fps: f32,
    pub cpu_fps: f32,
    /// The card had so little to do that it lowered its clock. It can do more than `gpu_fps`.
    #[serde(default)]
    pub card_rested: bool,
}

impl Limits {
    pub fn main(&self) -> Option<Limit> {
        self.shares.first().map(|s| s.0)
    }
    pub fn share(&self, l: Limit) -> f32 {
        self.shares.iter().find(|s| s.0 == l).map_or(0.0, |s| s.1)
    }
    /// The frame rate the PC could reach if nothing held the game back, in words. Far above what any
    /// screen shows, the exact number means nothing. And some limits count the time in a loop, which
    /// looks like work of the processor: it can do at least that much. So can a card that rested.
    pub fn reach(&self, fps: f32) -> String {
        if fps > 1000.0 {
            "more than 1000 FPS".into()
        } else if self.card_rested || (self.cpu_fps > 0.0 && fps >= self.cpu_fps) {
            format!("at least {fps:.0} FPS")
        } else {
            format!("about {fps:.0} FPS")
        }
    }
}

/// How firmly frames stick to one length.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pinned {
    /// The most common frame time.
    pub ms: f32,
    /// Share of frames with (nearly) that length.
    pub share: f32,
    /// Share of frames clearly shorter than it. A limit allows almost none.
    pub faster: f32,
}

pub fn pinned(ms: &[f32]) -> Pinned {
    if ms.is_empty() {
        return Pinned::default();
    }
    let mut v = ms.to_vec();
    v.sort_unstable_by(f32::total_cmp);
    let (mut best, mut from, mut a) = (0, 0, 0);
    for b in 0..v.len() {
        // Timers are off by up to half a millisecond, but not when a whole frame takes just one.
        while v[b] - v[a] > (v[a] * 0.04).max((v[a] * 0.12).min(0.5)) {
            a += 1;
        }
        if b + 1 - a > best {
            best = b + 1 - a;
            from = a;
        }
    }
    let ms = median(&v[from..from + best]);
    let n = v.len() as f32;
    Pinned { ms, share: best as f32 / n, faster: v.partition_point(|x| *x < ms * 0.9 - (ms * 0.06).min(0.25)) as f32 / n }
}

/// Frame rates people and games set as limits.
const ROUND: [f32; 38] = [
    24.0, 25.0, 30.0, 40.0, 45.0, 48.0, 50.0, 55.0, 59.0, 60.0, 62.0, 65.0, 70.0, 72.0, 75.0, 80.0, 85.0, 90.0, 95.0, 100.0, 110.0, 116.0, 117.0,
    118.0, 120.0, 140.0, 141.0, 144.0, 150.0, 160.0, 162.0, 165.0, 175.0, 180.0, 200.0, 240.0, 300.0, 360.0,
];

pub fn is_usual_cap(fps: f32, hz: f32) -> bool {
    let near = |x: f32, tol: f32| x > 0.0 && (fps / x - 1.0).abs() < tol;
    ROUND.iter().any(|r| near(*r, 0.006)) || (hz > 0.0 && (near(hz, 0.01) || near(hz / 2.0, 0.01) || near(hz / 3.0, 0.01) || near(reflex_cap(hz), 0.01)))
}

/// The limit NVIDIA Reflex and G-SYNC use for a given refresh rate.
pub fn reflex_cap(hz: f32) -> f32 {
    hz - hz * hz / 3600.0
}

fn name_cap(fps: f32, hz: f32, vsync: f32) -> CapKind {
    if hz > 0.0 {
        if vsync > 0.5 {
            for n in 1..=6u32 {
                if (fps * n as f32 / hz - 1.0).abs() < 0.03 {
                    return if n == 1 { CapKind::VSync } else { CapKind::VSyncStep(n) };
                }
            }
        }
        let r = reflex_cap(hz);
        if fps >= r * 0.985 && fps < hz * 0.995 {
            return CapKind::VariableRefresh;
        }
        if vsync <= 0.5 && at_screen_rate(fps, hz) {
            return CapKind::Screen;
        }
    }
    if vsync > 0.5 { CapKind::VSyncOther } else { CapKind::Limiter }
}

fn at_screen_rate(fps: f32, hz: f32) -> bool {
    hz > 0.0 && (fps / hz - 1.0).abs() < 0.015
}

/// Some graphics drivers do not sleep while a picture cannot be handed over yet. They stay in the
/// "show this" call and keep asking, which looks like work.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Asking {
    /// Share of the time the game spent in that call.
    held: f32,
    /// How much of its running time was such a loop, 0 to 1.
    part: f32,
}

fn asking(b: &Breakdown, frames: &[Frame]) -> Asking {
    let all: f32 = frames.iter().map(|f| f.ms).sum();
    let held = frames.iter().map(|f| f.present_ms.min(f.ms)).sum::<f32>() / all.max(0.1);
    let (mut windows, mut driver, mut own) = (0.0, 0.0, 0.0);
    for m in if b.trail.modules.is_empty() { &b.modules } else { &b.trail.modules } {
        match module(&m.name) {
            Some(ModuleRole::Windows) => windows += m.ms,
            Some(ModuleRole::GraphicsDriver) => driver += m.ms,
            None if m.name.ends_with(".sys") => windows += m.ms,
            _ => own += m.ms,
        }
    }
    // The loop asks Windows most of the time. A driver that is really at work stays in its own code.
    let part = if held >= 0.25 && windows > 0.0 && windows >= driver { (windows + driver) / (windows + driver + own) } else { 0.0 };
    Asking { held, part }
}

/// The game's busiest thread, without the time it only kept asking.
fn busiest(b: &Breakdown, a: Asking) -> f32 {
    let own = |run: f32| run - (run * a.part).min(a.held * b.len_ms);
    if a.part <= 0.0 {
        return b.top_thread_ms;
    }
    let Some(who) = b.trail.threads.first().filter(|_| !b.threads.is_empty()) else { return own(b.top_thread_ms) };
    let asks = |t: &ThreadUse| if t.name.is_empty() { who.name == format!("thread {}", t.tid) } else { who.name == t.name };
    b.threads.iter().map(|t| if asks(t) { own(t.run_ms) } else { t.run_ms }).fold(0.0, f32::max).min(b.top_thread_ms)
}

/// No work takes the same time to a hundredth of a millisecond, frame after frame. A limiter that
/// watches the clock in a loop does.
fn by_the_clock(ms: &[f32]) -> bool {
    let mid = median(ms);
    ms.iter().filter(|x| (**x - mid).abs() < 0.01).count() as f32 >= ms.len() as f32 * 0.7
}

/// The verdict for one second. `clock` is how fast the graphics card ran, 1 being its best. With
/// `at_screen` the game made just as many pictures as the screen can show.
fn judge(s: &Second, frames: &[Frame], threads: f32, hz: f32, clock: f32, at_screen: bool) -> Option<Limit> {
    let b = &s.b;
    if frames.len() < 5 || b.len_ms <= 0.0 {
        return None;
    }
    let ms: Vec<f32> = frames.iter().map(|f| f.ms).collect();
    let pin = pinned(&ms);
    // Only the game's own work counts. Another program that fills the card does not hold up a game
    // that hardly uses it.
    let card = b.frac(b.gpu_ms);
    let game = b.game_cpu_ms / (b.len_ms * threads);
    let others = b.other_cpu_ms / (b.len_ms * threads);
    let t = &b.trail;
    if t.len_ms < b.len_ms * 0.3 {
        // No trail (events were lost): judge by how busy things were.
        return Some(if card > 0.93 {
            Limit::Gpu
        } else if pin.share > 0.7 && pin.faster < 0.1 && b.frac(b.idle_ms) > 0.1 {
            Limit::Cap
        } else if others > 0.35 && others + game > 0.92 {
            Limit::Background
        } else if game > 0.8 {
            Limit::CpuAll
        } else if b.frac(b.cpu_ms) > 0.6 {
            Limit::Cpu
        } else {
            Limit::Waiting
        });
    }
    let f = |x: f32| t.frac(x);
    let a = asking(b, frames);
    let asked = (f(t.run_ms) * a.part).min(a.held);
    let run = f(t.run_ms) - asked;
    let (mut pause, mut on_card, mut unclear) = (f(t.pause_ms), f(t.gpu_ms + t.gpu_other_ms), 0.0);
    // What was it asking for? At the screen's own rate or a fixed one it is held back on purpose. And
    // if the card was busy all that time, it was the card.
    if at_screen || (pin.share >= 0.7 && pin.faster < 0.1) {
        pause += asked;
    } else if a.held <= card + 0.05 {
        on_card += asked;
    } else {
        unclear = asked;
    }
    // Work for the card without a break: nothing else can be the limit. Only a card that has slowed
    // itself down because a frame limit leaves it time looks the same.
    let relaxed = clock < 0.6 && pause >= 0.1 && pin.share >= 0.7 && pin.faster < 0.1;
    // A usual frame that keeps the card busy from start to end leaves nothing for a limit to hold back.
    let mut work: Vec<f32> = frames.iter().map(|f| f.gpu_ms).filter(|x| *x > 0.0).collect();
    work.sort_unstable_by(f32::total_cmp);
    let filled = card >= 0.8 && work.len() * 2 > frames.len() && median(&work) >= pin.ms * 0.97;
    // Reflex and similar let the game wait a moment on purpose, but the card still sets the pace.
    if !relaxed && (card >= 0.95 || filled || (card >= 0.88 && pin.share < 0.5)) {
        return Some(Limit::Gpu);
    }
    if pause >= 0.35 || (pause >= 0.06 && pin.share >= 0.5 && pin.faster < 0.2) || by_the_clock(&ms) {
        return Some(Limit::Cap);
    }
    if on_card >= 0.55 {
        return Some(Limit::Gpu);
    }
    // The one that hands the pictures over waits for another thread of the game that never rests.
    if asked >= 0.3 && b.frac(busiest(b, a)) >= 0.75 {
        return Some(Limit::Cpu);
    }
    // Some limiters never rest: they count the time in a loop, which looks like work.
    let limiter: f32 = t.modules.iter().filter(|m| matches!(module(&m.name), Some(ModuleRole::Limiter(_)))).map(|m| m.ms).sum();
    let steady = pin.share >= 0.85 && pin.faster < 0.05;
    if steady && is_usual_cap(1000.0 / pin.ms, hz) && (f(limiter) > 0.05 || (card < 0.7 && s.b.top_thread_ms < s.b.len_ms * 0.9)) {
        return Some(Limit::Cap);
    }
    let (disk, paging) = (f(t.disk_ms), f(t.paging_ms));
    if disk + paging >= 0.3 {
        return Some(if paging > disk { Limit::Memory } else { Limit::Disk });
    }
    let full = game + others >= 0.92;
    // Busy neighbours alone are not enough: only a game that has to wait for a core is held back.
    if f(t.starved_ms) >= 0.12 {
        return Some(if others >= game * 0.5 { Limit::Background } else { Limit::CpuAll });
    }
    if run + f(t.starved_ms) >= 0.5 {
        return Some(if full && game >= 0.6 { Limit::CpuAll } else { Limit::Cpu });
    }
    if on_card >= run.max(pause) {
        return Some(Limit::Gpu);
    }
    Some(if run >= f(t.other_ms + t.unknown_ms) + unclear { Limit::Cpu } else { Limit::Waiting })
}

/// Seconds in which the game made just as many pictures as the screen can show. A single second is
/// too short to tell: without VSync the frames are uneven, only their number is exact.
fn at_screen(r: &Recording, hz: f32) -> Vec<bool> {
    let mut at = 0;
    let mut sums: Vec<(f32, f32)> = Vec::new();
    for s in &r.timeline {
        let from = at;
        at += r.frames[from..].partition_point(|f| f.t <= s.t);
        sums.push(((at - from) as f32, r.frames[from..at].iter().map(|f| f.ms).sum()));
    }
    let fps = |v: &[(f32, f32)]| v.iter().map(|x| x.0).sum::<f32>() * 1000.0 / v.iter().map(|x| x.1).sum::<f32>().max(0.1);
    let near = |i: usize| at_screen_rate(fps(&sums[i.saturating_sub(2)..(i + 3).min(sums.len())]), hz);
    (0..sums.len()).map(|i| hz > 0.0 && (fps(&sums[i..=i]) / hz - 1.0).abs() < 0.05 && near(i)).collect()
}

/// The screen the game was on, or most likely was on.
pub fn screen(r: &Recording) -> Option<&DisplayInfo> {
    let d = &r.system.displays;
    r.game.display.and_then(|i| d.get(i)).or_else(|| d.iter().find(|d| d.primary)).or(d.first())
}

pub fn screen_hz(r: &Recording) -> f32 {
    screen(r).map_or(0.0, |d| d.hz)
}

/// `counts[i]` tells whether second `i` belongs to the play time.
pub fn limits(r: &Recording, counts: &[bool]) -> Limits {
    let hz = screen_hz(r);
    let threads = r.system.threads.max(1) as f32;
    let mut out = Limits::default();
    let mut at = 0;
    let mut capped = Vec::new();
    let mut vsync = (0u32, 0u32);
    let top_clock = r.game.gpu.and_then(|i| r.system.gpus.get(i)).map_or(0.0, |g| g.max_core_mhz);
    let (mut gpu_time, mut cpu_time) = ((0.0f32, 0u32), (0.0f32, 0u32));
    let near = at_screen(r, hz);
    let mut clocks = Vec::new();
    for (i, s) in r.timeline.iter().enumerate() {
        let from = at;
        while at < r.frames.len() && r.frames[at].t <= s.t {
            at += 1;
        }
        let frames = &r.frames[from..at];
        let play = counts.get(i).copied().unwrap_or(true);
        let clock = r.game.gpu.and_then(|i| s.gpus.get(i)).map_or(0.0, |g| g.core_mhz);
        let clock = if clock > 0.0 && top_clock > 0.0 { clock / top_clock } else { 1.0 };
        let limit = if play { judge(s, frames, threads, hz, clock, near[i]) } else { None };
        let fps = if s.b.len_ms > 0.0 { frames.len() as f32 * 1000.0 / s.b.len_ms } else { 0.0 };
        out.moments.push(Moment { t: s.t, fps, limit });
        let n = frames.len() as u32;
        if limit.is_some() && s.b.gpu_ms > 0.0 {
            // What stood in line behind other programs is not time the game's frames need.
            let need = s.card.as_ref().filter(|c| c.game_ms > 0.0 && c.len_ms > 0.0).map_or(f32::MAX, |c| c.frac(c.game_ms) * s.b.len_ms);
            gpu_time = (gpu_time.0 + s.b.gpu_ms.min(need), gpu_time.1 + n);
            clocks.push(clock);
        }
        match limit {
            Some(Limit::Cap) => {
                capped.extend(frames.iter().map(|f| f.ms));
                vsync = (vsync.0 + frames.iter().filter(|f| f.sync >= 1).count() as u32, vsync.1 + n);
            }
            Some(_) => {}
            None => continue,
        }
        cpu_time = (cpu_time.0 + busiest(&s.b, asking(&s.b, frames)), cpu_time.1 + n);
    }
    smooth(&mut out.moments);

    let judged: Vec<Limit> = out.moments.iter().filter_map(|m| m.limit).collect();
    for l in &judged {
        match out.shares.iter_mut().find(|s| s.0 == *l) {
            Some(s) => s.1 += 1.0,
            None => out.shares.push((*l, 1.0)),
        }
    }
    let n = judged.len().max(1) as f32;
    out.shares.iter_mut().for_each(|s| s.1 /= n);
    out.shares.sort_by(|a, b| b.1.total_cmp(&a.1));

    let per = |t: (f32, u32)| if t.0 > 0.0 { t.1 as f32 * 1000.0 / t.0 } else { 0.0 };
    out.gpu_fps = per(gpu_time);
    out.cpu_fps = per(cpu_time);
    out.card_rested = !clocks.is_empty() && mean(clocks.iter().copied()) < 0.75 && out.share(Limit::Gpu) < 0.3;
    if !capped.is_empty() && out.share(Limit::Cap) > 0.1 {
        let p = pinned(&capped);
        // Limiters often alternate a little; the average over the pinned frames is exact.
        let near: Vec<f32> = capped.iter().copied().filter(|m| (*m / p.ms - 1.0).abs() < 0.25).collect();
        let vsync = vsync.0 as f32 / vsync.1.max(1) as f32;
        // Without VSync the game does not notice when the screen takes a picture. Its frames are
        // uneven then, only their number is exact.
        let whole = 1000.0 / mean(capped.iter().copied()).max(0.01);
        let fps = if vsync <= 0.5 && at_screen_rate(whole, hz) { whole } else { 1000.0 / mean(near.iter().copied()).max(0.01) };
        out.cap = Some(Cap { fps, kind: name_cap(fps, hz, vsync) });
    }
    out
}

/// A single odd second between two equal neighbours takes their side.
fn smooth(m: &mut [Moment]) {
    for i in 1..m.len().saturating_sub(1) {
        let (a, b) = (m[i - 1].limit, m[i + 1].limit);
        if a.is_some() && a == b && m[i].limit.is_some() && !matches!(m[i].limit, Some(Limit::Disk | Limit::Memory | Limit::Background)) {
            m[i].limit = a;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn second(t: f64, set: impl Fn(&mut Breakdown)) -> Second {
        let mut b = Breakdown { len_ms: 1000.0, ..Default::default() };
        b.trail.len_ms = 1000.0;
        set(&mut b);
        Second { t, b, focused: true, cpu_limit: 100.0, ..Default::default() }
    }

    fn run(fps: f32, jitter: f32, hz: f32, sync: i8, set: impl Fn(&mut Breakdown)) -> Limits {
        let mut r = Recording::default();
        r.system.threads = 16;
        r.system.displays.push(DisplayInfo { hz, max_hz: hz, primary: true, ..Default::default() });
        let (mut t, mut i) = (0.0f64, 0u32);
        while t < 10.0 {
            // A repeatable, uneven pattern.
            let wobble = ((i * 7919) % 101) as f32 / 50.0 - 1.0;
            let ms = 1000.0 / fps * (1.0 + jitter * wobble);
            t += ms as f64 / 1000.0;
            r.frames.push(Frame { t, ms, sync, ..Default::default() });
            i += 1;
        }
        r.timeline = (1..=10).map(|s| second(s as f64, &set)).collect();
        limits(&r, &[true; 10])
    }

    #[test]
    fn graphics_card() {
        let l = run(80.0, 0.1, 144.0, 0, |b| {
            b.gpu_ms = 985.0;
            b.top_thread_ms = 400.0;
            b.trail.gpu_ms = 960.0;
            b.trail.run_ms = 40.0;
        });
        assert_eq!(l.main(), Some(Limit::Gpu));
        assert!((l.gpu_fps - 81.2).abs() < 1.5, "{}", l.gpu_fps);
        assert!((l.cpu_fps - 200.0).abs() < 4.0, "{}", l.cpu_fps);
        assert_eq!(l.cap, None);
    }

    #[test]
    fn a_busy_card_is_the_limit_even_when_frames_are_steady() {
        // Even load: every frame takes the same time, and part of the waiting looks like a pause.
        let steady = |b: &mut Breakdown| {
            b.gpu_ms = 1000.0;
            b.top_thread_ms = 30.0;
            b.trail.gpu_ms = 750.0;
            b.trail.pause_ms = 240.0;
        };
        assert_eq!(run(63.0, 0.01, 240.0, 0, steady).main(), Some(Limit::Gpu));
        // The same load of another program says nothing about the game.
        let l = run(100.0, 0.02, 240.0, 0, |b| {
            b.gpu_ms = 200.0;
            b.gpu_other_ms = 980.0;
            b.top_thread_ms = 200.0;
            b.trail.pause_ms = 700.0;
            b.trail.run_ms = 300.0;
        });
        assert_eq!(l.main(), Some(Limit::Cap));
    }

    #[test]
    fn a_thousand_frames_a_second_are_not_a_limit() {
        let mut r = Recording::default();
        r.system.threads = 16;
        r.system.displays.push(DisplayInfo { hz: 240.0, max_hz: 240.0, primary: true, ..Default::default() });
        let (mut t, mut i) = (0.0f64, 0u32);
        while t < 5.0 {
            // Every eighth frame has to wait for the desktop.
            let ms = if i % 8 == 0 { 2.1 } else { 1.03 + (i % 5) as f32 * 0.01 };
            t += ms as f64 / 1000.0;
            r.frames.push(Frame { t, ms, gpu_ms: 1.05, ..Default::default() });
            i += 1;
        }
        r.timeline = (1..=5)
            .map(|s| {
                second(s as f64, |b| {
                    b.gpu_ms = 880.0;
                    b.trail.pause_ms = 100.0;
                    b.trail.gpu_ms = 600.0;
                    b.trail.run_ms = 300.0;
                })
            })
            .collect();
        assert_eq!(limits(&r, &[true; 5]).main(), Some(Limit::Gpu));
        // The same with little to do for the card is a limit after all.
        r.frames.iter_mut().for_each(|f| f.gpu_ms = 0.4);
        r.timeline.iter_mut().for_each(|s| s.b.gpu_ms = 350.0);
        assert_eq!(limits(&r, &[true; 5]).main(), Some(Limit::Cap));
    }

    #[test]
    fn reflex_pauses_do_not_hide_the_card() {
        let l = run(110.0, 0.12, 240.0, 0, |b| {
            b.gpu_ms = 930.0;
            b.top_thread_ms = 400.0;
            b.trail.pause_ms = 450.0;
            b.trail.gpu_ms = 250.0;
            b.trail.run_ms = 300.0;
        });
        assert_eq!(l.main(), Some(Limit::Gpu));
    }

    #[test]
    fn a_limit_lets_the_card_slow_down() {
        let mut r = Recording::default();
        r.system.threads = 16;
        r.system.displays.push(DisplayInfo { hz: 144.0, max_hz: 144.0, primary: true, ..Default::default() });
        r.system.gpus.push(GpuInfo { max_core_mhz: 2700.0, ..Default::default() });
        r.game.gpu = Some(0);
        r.frames = (1..=600).map(|i| Frame { t: i as f64 / 60.0, ms: 16.667, sync: 0, ..Default::default() }).collect();
        r.timeline = (1..=10)
            .map(|t| {
                let mut s = second(t as f64, |b| {
                    b.gpu_ms = 970.0;
                    b.trail.pause_ms = 600.0;
                    b.trail.run_ms = 400.0;
                });
                s.gpus.push(GpuSample { core_mhz: 700.0, ..Default::default() });
                s
            })
            .collect();
        let l = limits(&r, &[true; 10]);
        assert_eq!((l.main(), l.card_rested), (Some(Limit::Cap), true));
        assert!(l.reach(l.gpu_fps).starts_with("at least "), "{}", l.reach(l.gpu_fps));
        r.timeline.iter_mut().for_each(|s| s.gpus[0].core_mhz = 2600.0);
        let l = limits(&r, &[true; 10]);
        assert_eq!((l.main(), l.card_rested), (Some(Limit::Gpu), false));
    }

    #[test]
    fn one_busy_thread() {
        let l = run(125.0, 0.08, 240.0, 0, |b| {
            b.gpu_ms = 450.0;
            b.top_thread_ms = 980.0;
            b.game_cpu_ms = 2500.0;
            b.trail.run_ms = 930.0;
            b.trail.gpu_ms = 50.0;
        });
        assert_eq!(l.main(), Some(Limit::Cpu));
        assert!((l.gpu_fps - 277.0).abs() < 6.0);
    }

    #[test]
    fn steady_work_is_not_mistaken_for_a_limit() {
        // Exactly the same work every frame, at a rate that happens to be a usual limit.
        let l = run(120.0, 0.003, 240.0, 0, |b| {
            b.gpu_ms = 300.0;
            b.top_thread_ms = 995.0;
            b.trail.run_ms = 990.0;
        });
        assert_eq!(l.main(), Some(Limit::Cpu));
        // But nothing is that exact except a loop that watches the clock.
        let l = run(120.0, 0.0002, 240.0, 0, |b| {
            b.gpu_ms = 300.0;
            b.top_thread_ms = 940.0;
            b.trail.run_ms = 940.0;
            b.trail.pause_ms = 50.0;
        });
        assert_eq!((l.main(), l.cap.map(|c| c.fps.round())), (Some(Limit::Cap), Some(120.0)));
        assert_eq!(l.reach(l.cpu_fps), "at least 128 FPS");
    }

    #[test]
    fn limits_and_vsync() {
        let calm = |b: &mut Breakdown| {
            b.gpu_ms = 300.0;
            b.top_thread_ms = 200.0;
            b.trail.pause_ms = 700.0;
            b.trail.run_ms = 300.0;
        };
        let l = run(100.0, 0.02, 240.0, 0, calm);
        assert_eq!(l.main(), Some(Limit::Cap));
        let c = l.cap.unwrap();
        assert!((c.fps - 100.0).abs() < 0.5);
        assert_eq!(c.kind, CapKind::Limiter);
        assert_eq!(run(144.0, 0.01, 144.0, 1, calm).cap.unwrap().kind, CapKind::VSync);
        assert_eq!(run(30.0, 0.01, 60.0, 1, calm).cap.unwrap().kind, CapKind::VSyncStep(2));
        assert_eq!(run(138.0, 0.02, 144.0, 0, calm).cap.unwrap().kind, CapKind::VariableRefresh);
        // Counting the time in a loop: the thread is busy, but not all the time.
        let l = run(120.0, 0.004, 240.0, 0, |b| {
            b.gpu_ms = 300.0;
            b.top_thread_ms = 700.0;
            b.trail.run_ms = 960.0;
            b.trail.modules.push(Share { name: "RTSSHooks64.dll".into(), ms: 400.0 });
        });
        assert_eq!(l.main(), Some(Limit::Cap));
    }

    #[test]
    fn a_driver_that_keeps_asking_does_no_work() {
        let share = |name: &str, ms: f32| Share { name: name.into(), ms };
        let run = |fps: f32, jitter: f32, held: f32, card: f32, modules: &[(&str, f32)], worker: f32| {
            let mut r = Recording::default();
            r.system.threads = 16;
            r.system.displays.push(DisplayInfo { hz: 240.0, max_hz: 240.0, primary: true, ..Default::default() });
            let (mut t, mut i) = (0.0f64, 0u32);
            while t < 5.0 {
                let ms = 1000.0 / fps * (1.0 + jitter * (((i * 7919) % 101) as f32 / 50.0 - 1.0));
                t += ms as f64 / 1000.0;
                r.frames.push(Frame { t, ms, present_ms: ms * held, ..Default::default() });
                i += 1;
            }
            r.timeline = (1..=5)
                .map(|s| {
                    second(s as f64, |b| {
                        b.gpu_ms = card;
                        b.top_thread_ms = 800.0_f32.max(worker);
                        b.threads = vec![ThreadUse { name: "main".into(), run_ms: 800.0, ..Default::default() }, ThreadUse { tid: 7, run_ms: worker, ..Default::default() }];
                        b.trail.run_ms = 620.0;
                        b.trail.gpu_ms = 180.0;
                        b.trail.pause_ms = 190.0;
                        b.trail.threads = vec![share("main", 600.0), share("thread 7", 20.0)];
                        b.trail.modules = modules.iter().map(|m| share(m.0, m.1)).collect();
                    })
                })
                .collect();
            limits(&r, &[true; 5])
        };
        let loops = [("ntdll.dll", 230.0), ("ntoskrnl.exe", 200.0), ("nvwgf2umx.dll", 170.0), ("nvlddmkm.sys", 10.0)];
        // As fast as the screen, and nobody has much to do.
        let l = run(241.0, 0.4, 0.9, 760.0, &loops, 40.0);
        assert_eq!((l.main(), l.cap.map(|c| c.kind)), (Some(Limit::Cap), Some(CapKind::Screen)));
        assert!(l.cpu_fps > 1000.0, "{}", l.cpu_fps);
        // The driver's own frame limit.
        let l = run(97.0, 0.01, 0.9, 400.0, &loops, 40.0);
        assert_eq!((l.main(), l.cap.map(|c| c.kind)), (Some(Limit::Cap), Some(CapKind::Limiter)));
        // It asks for as long as the card is busy.
        assert_eq!(run(130.0, 0.4, 0.8, 850.0, &loops, 40.0).main(), Some(Limit::Gpu));
        // Another thread of the game is late with its work.
        let l = run(130.0, 0.4, 0.8, 500.0, &loops, 950.0);
        assert_eq!(l.main(), Some(Limit::Cpu));
        assert!((l.cpu_fps - 137.0).abs() < 3.0, "{}", l.cpu_fps);
        // Neither of them: nobody knows.
        assert_eq!(run(130.0, 0.4, 0.8, 500.0, &loops, 40.0).main(), Some(Limit::Waiting));
        // The driver is really at work, or the game is.
        assert_eq!(run(130.0, 0.4, 0.8, 500.0, &[("nvwgf2umx.dll", 500.0), ("ntdll.dll", 100.0)], 40.0).main(), Some(Limit::Cpu));
        assert_eq!(run(130.0, 0.4, 0.1, 500.0, &[("game.exe", 500.0), ("ntdll.dll", 100.0)], 40.0).main(), Some(Limit::Cpu));
    }

    #[test]
    fn other_programs_and_all_cores() {
        let l = run(70.0, 0.2, 144.0, 0, |b| {
            b.gpu_ms = 500.0;
            b.game_cpu_ms = 4000.0;
            b.other_cpu_ms = 11_900.0;
            b.trail.run_ms = 750.0;
            b.trail.starved_ms = 200.0;
        });
        assert_eq!(l.main(), Some(Limit::Background));
        // Other programs fill the PC, but the game gets its core whenever it wants one.
        let l = run(70.0, 0.2, 144.0, 0, |b| {
            b.gpu_ms = 500.0;
            b.game_cpu_ms = 1000.0;
            b.other_cpu_ms = 14_000.0;
            b.trail.run_ms = 970.0;
            b.trail.starved_ms = 30.0;
        });
        assert_eq!(l.main(), Some(Limit::Cpu));
        let l = run(70.0, 0.2, 144.0, 0, |b| {
            b.gpu_ms = 500.0;
            b.game_cpu_ms = 15_000.0;
            b.other_cpu_ms = 500.0;
            b.trail.run_ms = 850.0;
            b.trail.starved_ms = 140.0;
        });
        assert_eq!(l.main(), Some(Limit::CpuAll));
    }

    #[test]
    fn disk_and_memory() {
        let l = run(20.0, 0.5, 60.0, 0, |b| b.trail.disk_ms = 600.0);
        assert_eq!(l.main(), Some(Limit::Disk));
        let l = run(20.0, 0.5, 60.0, 0, |b| b.trail.paging_ms = 600.0);
        assert_eq!(l.main(), Some(Limit::Memory));
    }
}
