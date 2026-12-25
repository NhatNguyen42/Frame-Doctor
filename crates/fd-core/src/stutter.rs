//! What caused each slow frame.
//!
//! An ordinary frame of the same recording is the yardstick. Whatever took longer in the slow frame
//! than it does in an ordinary one is what the frame was slow *because of*.

use serde::{Deserialize, Serialize};

use crate::limits::screen_hz;
use crate::model::*;
use crate::programs::{ModuleRole, module};
use crate::stats::{mean, median};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Cause {
    /// Shaders were being built.
    Shaders,
    /// The engine cleared out unused memory.
    Garbage,
    /// The game's own code had more to do.
    GameWork,
    /// The graphics driver kept the processor busy.
    DriverWork,
    /// The picture was heavier for the graphics card.
    GpuWork,
    /// The graphics card had slowed its clock.
    GpuClock,
    /// Graphics memory was full.
    VramFull,
    /// Another program used the graphics card.
    GpuProgram(String),
    /// Another program had the processor.
    Background(String),
    /// The game's own threads filled every core.
    CpuFull,
    /// RAM was full.
    MemoryFull,
    /// The game waited for its files.
    Loading,
    /// The disk was busy with another program.
    DiskBusy(String),
    /// A device driver blocked the processor.
    Driver(String),
    /// The game waited for another program.
    Program(String),
    Overlay(String),
    AntiCheat(String),
    /// Slightly too slow for the screen's rhythm, so VSync held the frame for one more refresh.
    Refresh,
    /// The picture was finished, but Windows put it on the screen late.
    Screen,
    /// The game waited for a timer or for itself.
    Pause,
    AltTab,
    Unknown,
}

/// One moment the player could feel: slow frames close together count as one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stutter {
    /// Seconds since the start of the recording.
    pub t: f64,
    pub worst_ms: f32,
    /// Time lost compared with ordinary frames.
    pub extra_ms: f32,
    pub normal_ms: f32,
    pub frames: u32,
    /// Causes with their share (0 to 1), largest first.
    pub causes: Vec<(Cause, f32)>,
    /// Index into [`Recording::spikes`] of the worst frame.
    pub spike: usize,
    /// The player pressed the "that felt bad" key right after it.
    pub marked: bool,
}

impl Stutter {
    pub fn cause(&self) -> &Cause {
        self.causes.first().map_or(&Cause::Unknown, |c| &c.0)
    }
}

/// All stutters with the same main cause.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub cause: Cause,
    pub count: u32,
    pub extra_ms: f32,
    pub worst_ms: f32,
    /// How clearly the cause stood out, 0 to 1.
    pub sure: f32,
    pub times: Vec<f64>,
}

/// Averages over the ordinary frames of a recording.
pub struct Normal {
    b: Breakdown,
    /// How much of the lost time on the card was the game's own work, over all the smaller hitches.
    own_part: Option<f32>,
}

impl Normal {
    pub fn of(r: &Recording) -> Normal {
        let mut b = Breakdown::default();
        for n in &r.normal {
            b.add(n);
        }
        let k = 1.0 / r.normal.len().max(1) as f32;
        let scale = |v: &mut Vec<Share>| v.iter_mut().for_each(|s| s.ms *= k);
        for v in [&mut b.len_ms, &mut b.shader_ms, &mut b.driver_ms, &mut b.disk_mb, &mut b.gpu_ms, &mut b.game_cpu_ms, &mut b.other_cpu_ms] {
            *v *= k;
        }
        let t = &mut b.trail;
        for v in [
            &mut t.len_ms,
            &mut t.run_ms,
            &mut t.starved_ms,
            &mut t.gpu_ms,
            &mut t.gpu_other_ms,
            &mut t.disk_ms,
            &mut t.paging_ms,
            &mut t.pause_ms,
            &mut t.other_ms,
            &mut t.unknown_ms,
        ] {
            *v *= k;
        }
        scale(&mut t.modules);
        scale(&mut t.others);
        b.drivers.iter_mut().for_each(|d| d.total_ms *= k);
        let (mut own, mut lost) = (0.0, 0.0);
        for sp in &r.spikes {
            let extra = sp.b.trail.gpu_ms - b.trail.gpu_ms;
            if let Some((o, each)) = own_work(sp, r)
                && extra > 0.0
                && extra < each * TOO_SMALL
            {
                own += o;
                lost += extra;
            }
        }
        Normal { b, own_part: (lost > 0.0).then(|| (own / lost).clamp(0.0, 1.0)) }
    }

    fn module(&self, name: &str) -> f32 {
        self.b.trail.modules.iter().find(|m| m.name == name).map_or(0.0, |m| m.ms)
    }
}

/// Adds `ms` to a cause that may already be in the list.
fn put(list: &mut Vec<(Cause, f32)>, cause: Cause, ms: f32) {
    if ms > 0.0 {
        match list.iter_mut().find(|c| c.0 == cause) {
            Some(c) => c.1 += ms,
            None => list.push((cause, ms)),
        }
    }
}

fn is_page_file(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with("pagefile.sys") || p.ends_with("swapfile.sys")
}

/// Was RAM short during that second?
fn ram_short(s: &Second) -> bool {
    let total = s.ram_used_mb + s.ram_avail_mb;
    total > 0.0 && (s.ram_avail_mb < 1000.0 || s.ram_avail_mb < total * 0.05)
}

pub fn vram_full(s: &Second, card: Option<usize>, total_mb: f32) -> bool {
    let used = card.and_then(|c| s.gpus.get(c)).map_or(0.0, |g| g.vram_used_mb);
    s.vram_spill_mb > 100.0 || (total_mb > 0.0 && used > total_mb * 0.97)
}

/// The programs that kept the graphics card from the game in a slow frame, and for how long, in
/// milliseconds. Windows accounts for work when it is finished, about ten times a second, so small
/// amounts mean nothing. `extra` is how much longer than usual the frame spent on the card.
fn card_guests(sp: &Spike, extra: f32, n: &Normal, r: &Recording) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    let Some(c) = &sp.card else { return out };
    // Only what was not the game's own work can be put down to others.
    let own = own_part(sp, extra, n, r);
    let mut left = extra * (1.0 - own.unwrap_or(0.0));
    let usual = |name: &str| median(&r.timeline.iter().filter_map(|s| s.card.as_ref()).map(|c| c.share_of(name)).collect::<Vec<_>>());
    let more = c.others.iter().map(|o| (o, o.ms - usual(&o.name) * c.len_ms)).max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((o, ms)) = more.filter(|m| m.1 > 4.0 && m.1 >= extra * 0.4) {
        let part = ms.min(left);
        out.push((o.name.clone(), part));
        left -= part;
    }
    if own.is_some_and(|o| o < 0.5) {
        // A program that uses the card all the time takes its turns between the game's pictures,
        // and now and then one turn more.
        let always = c.others.iter().max_by(|a, b| a.ms.total_cmp(&b.ms)).filter(|o| c.share_of(&o.name) >= 0.1 && o.ms >= extra * 0.5);
        if let Some(name) = always.map(|o| o.name.clone()).or_else(|| in_line(sp, extra, r)) {
            out.push((name, left));
        }
    }
    out
}

/// Now and then the accounting misses something. Then it was the program that had work on the card
/// during most of the frame, and that is known to use the card that much.
fn in_line(sp: &Spike, extra: f32, r: &Recording) -> Option<String> {
    let most = |name: &str| r.timeline.iter().filter_map(|s| s.card.as_ref()).flat_map(|c| &c.others).filter(|o| o.name == name).map(|o| o.ms).fold(0.0, f32::max);
    let there = sp.b.gpu_others.iter().filter(|o| o.ms >= sp.ms * 0.5).map(|o| (&o.name, most(&o.name)));
    there.filter(|o| o.1 >= extra * 0.5).max_by(|a, b| a.1.total_cmp(&b.1)).map(|o| o.0.clone())
}

/// How much more than usual the card worked for the game itself around a slow frame, and what it
/// usually does for one picture, in milliseconds. None where Windows does not tell.
fn own_work(sp: &Spike, r: &Recording) -> Option<(f32, f32)> {
    let c = sp.card.as_ref().filter(|c| c.frames > 0.0)?;
    let at = |t: f64| r.timeline.partition_point(|s| s.t < t);
    let each: Vec<f32> = r.timeline[at(sp.t - 10.0)..at(sp.t + 10.0)].iter().filter_map(|s| s.card.as_ref()?.each_ms()).collect();
    let usual = median(&each);
    (!each.is_empty()).then(|| (c.game_ms - usual * c.frames, usual))
}

/// The accounting is off by a picture or two. A frame that lost less than this many cannot be judged
/// alone, but all of them together can.
const TOO_SMALL: f32 = 2.5;

/// How much of the longer time on the card was the game's own doing, 0 to 1?
fn own_part(sp: &Spike, extra: f32, n: &Normal, r: &Recording) -> Option<f32> {
    let (own, each) = own_work(sp, r)?;
    if extra < each * TOO_SMALL { n.own_part } else { Some((own / extra).clamp(0.0, 1.0)) }
}

/// Did one picture around a gap on the screen keep the card clearly longer than its neighbours did?
fn heavy_picture(sp: &Spike, extra: f32, r: &Recording) -> bool {
    let at = |t: f64| r.frames.partition_point(|f| f.t < t);
    // The picture may have been waiting in line for a moment before the gap.
    let from = sp.t - sp.ms as f64 / 1000.0 - 0.1;
    let times = |a: usize, b: usize| r.frames[a..b].iter().map(|f| f.gpu_ms).collect::<Vec<_>>();
    let usual = median(&times(at(from - 2.0), at(from)));
    times(at(from), at(sp.t)).into_iter().fold(0.0, f32::max) - usual >= extra * 0.3
}

/// The causes of one slow frame with their shares, largest first.
pub fn explain(sp: &Spike, n: &Normal, r: &Recording) -> Vec<(Cause, f32)> {
    let b = &sp.b;
    let t = &b.trail;
    let mut c: Vec<(Cause, f32)> = Vec::new();
    if sp.focus_change && sp.ms > 60.0 {
        return vec![(Cause::AltTab, 1.0)];
    }
    // The second in which it ended, for the slower readings.
    let sec = r.timeline.iter().find(|s| s.t >= sp.t).or(r.timeline.last());
    let nt = &n.b.trail;
    let more = |a: f32, b: f32| (a - b).max(0.0);

    // Some graphics drivers do not sleep while the card catches up, they keep asking whether it is
    // done. If the card had the game's work all the time, and much more of it than usual, then that
    // is what the driver was waiting for.
    let extra = more(sp.ms, sp.normal_ms);
    let card_held = b.frac(b.gpu_ms) >= 0.9 && more(b.gpu_ms, n.b.gpu_ms) >= extra * 0.6;
    let mut asking = 0.0;

    // ----- code was running -----
    let run = more(t.run_ms, nt.run_ms);
    if run > 0.0 {
        let stolen = more(b.driver_ms, n.b.driver_ms).min(run);
        // A few routine interrupts are always there; only a real blockade counts.
        let stolen = if stolen > (run * 0.3).max(1.0) { stolen } else { 0.0 };
        if stolen > 0.0 {
            let worst = b.drivers.iter().max_by(|a, b| a.total_ms.total_cmp(&b.total_ms));
            put(&mut c, Cause::Driver(worst.map_or(String::new(), |d| d.name.clone())), stolen);
        }
        let mut left = run - stolen;
        if card_held {
            let of = |role: fn(&ModuleRole) -> bool| -> f32 {
                t.modules.iter().filter(|m| module(&m.name).is_some_and(|r| role(&r))).map(|m| more(m.ms, n.module(&m.name))).sum()
            };
            let driver = of(|r| matches!(r, ModuleRole::GraphicsDriver));
            let windows = of(|r| matches!(r, ModuleRole::Windows));
            let all: f32 = t.modules.iter().map(|m| more(m.ms, n.module(&m.name))).sum();
            // Such a loop spends most of its time inside Windows, so the few samples in the driver may
            // be missing. Then it is enough that the game's own code does not show up.
            if driver > 0.0 || all - windows <= all * 0.1 {
                asking = if all > 0.0 { left * (driver + windows) / all } else { left };
                left -= asking;
            }
        }
        let mut parts: Vec<(Cause, f32)> = Vec::new();
        for m in &t.modules {
            let extra = more(m.ms, n.module(&m.name));
            let role = module(&m.name);
            if asking > 0.0 && matches!(role, Some(ModuleRole::GraphicsDriver)) {
                continue;
            }
            let cause = match role {
                Some(ModuleRole::ShaderCompiler) => Cause::Shaders,
                Some(ModuleRole::Memory) => Cause::Garbage,
                Some(ModuleRole::GraphicsDriver) => Cause::DriverWork,
                Some(ModuleRole::Overlay(n)) => Cause::Overlay(n.into()),
                Some(ModuleRole::AntiCheat(n)) => Cause::AntiCheat(n.into()),
                Some(ModuleRole::Limiter(_)) => Cause::Pause,
                // Windows works on behalf of whoever called it.
                Some(ModuleRole::Windows) => continue,
                _ => Cause::GameWork,
            };
            put(&mut parts, cause, extra);
        }
        let sum: f32 = parts.iter().map(|p| p.1).sum();
        if sum > 0.0 {
            parts.iter_mut().for_each(|p| p.1 *= left / sum);
        } else {
            parts.push((Cause::GameWork, left));
        }
        // Direct3D 12 says itself when it builds shaders, whatever file the code is in.
        let built = more(b.shader_ms, n.b.shader_ms).min(left);
        let have = parts.iter().find(|p| p.0 == Cause::Shaders).map_or(0.0, |p| p.1);
        if built > have && built > left * 0.3 {
            let k = if left > have { (left - built) / (left - have) } else { 0.0 };
            parts.iter_mut().filter(|p| p.0 != Cause::Shaders).for_each(|p| p.1 *= k);
            put(&mut parts, Cause::Shaders, built - have);
        }
        for (cause, ms) in parts {
            put(&mut c, cause, ms);
        }
    }

    // ----- it wanted to run -----
    let starved = more(t.starved_ms, nt.starved_ms);
    if starved > 0.0 {
        let top = b.others.first();
        let cause = match top {
            Some(o) if b.other_cpu_ms > b.game_cpu_ms * 0.5 && o.ms > 0.0 => Cause::Background(o.name.clone()),
            _ => Cause::CpuFull,
        };
        put(&mut c, cause, starved);
    }

    // ----- the graphics card -----
    let mut gpu = more(t.gpu_ms, nt.gpu_ms) + asking;
    if gpu > 0.0 {
        for (name, ms) in card_guests(sp, gpu, n, r) {
            put(&mut c, Cause::GpuProgram(name), ms);
            gpu -= ms;
        }
    }
    if gpu > 0.0 && sp.screen && !heavy_picture(sp, gpu, r) {
        // The card worked as always and finished one picture after the other, but Windows left them out.
        put(&mut c, Cause::Screen, gpu);
        gpu = 0.0;
    }
    if gpu > 0.0 {
        let card = r.game.gpu;
        let total = card.and_then(|i| r.system.gpus.get(i)).map_or(0.0, |g| g.vram_mb);
        let clock = |s: &Second| card.and_then(|i| s.gpus.get(i)).map_or(0.0, |g| g.core_mhz);
        let usual = median(&r.timeline.iter().map(clock).filter(|m| *m > 0.0).collect::<Vec<_>>());
        let cause = match sec {
            Some(s) if vram_full(s, card, total) => Cause::VramFull,
            Some(s) if clock(s) > 0.0 && clock(s) < usual * 0.75 => Cause::GpuClock,
            _ => Cause::GpuWork,
        };
        put(&mut c, cause, gpu);
    }
    let gpu_other = more(t.gpu_other_ms, nt.gpu_other_ms);
    put(&mut c, Cause::GpuProgram(b.gpu_others.first().map_or(String::new(), |o| o.name.clone())), gpu_other);

    // ----- data -----
    let disk = more(t.disk_ms, nt.disk_ms);
    let paging = more(t.paging_ms, nt.paging_ms);
    let busy = match b.disk_others.first() {
        Some(o) if o.ms > 20.0 && b.other_disk_mb > b.disk_mb * 4.0 => Cause::DiskBusy(o.name.clone()),
        _ => Cause::Loading,
    };
    put(&mut c, busy.clone(), disk);
    if paging > 0.0 {
        let swapped = b.files.iter().any(|f| is_page_file(&f.path));
        put(&mut c, if swapped || sec.is_some_and(ram_short) { Cause::MemoryFull } else { busy }, paging);
    }

    // ----- waiting -----
    let pause = more(t.pause_ms, nt.pause_ms);
    if pause > 0.0 {
        let hz = screen_hz(r);
        let step = if hz > 0.0 { 1000.0 / hz } else { 0.0 };
        let vsync = r.frames.partition_point(|f| f.t < sp.t - 1e-4);
        let vsync = r.frames.get(vsync).is_some_and(|f| f.sync >= 1);
        put(&mut c, if sp.screen { Cause::Screen } else if vsync && pause <= step * 1.6 { Cause::Refresh } else { Cause::Pause }, pause);
    }
    let other = more(t.other_ms, nt.other_ms);
    if other > 0.0 {
        let sum: f32 = t.others.iter().map(|o| o.ms).sum();
        for o in &t.others {
            let cause = if o.name.to_ascii_lowercase().ends_with(".sys") { Cause::Driver(o.name.clone()) } else { Cause::Program(o.name.clone()) };
            put(&mut c, cause, other * o.ms / sum);
        }
    }
    put(&mut c, Cause::Unknown, more(t.unknown_ms, nt.unknown_ms));

    if c.is_empty() {
        return vec![(Cause::Unknown, 1.0)];
    }
    let sum: f32 = c.iter().map(|x| x.1).sum();
    c.iter_mut().for_each(|x| x.1 /= sum);
    c.sort_by(|a, b| b.1.total_cmp(&a.1));
    c.retain(|x| x.1 >= 0.05);
    c.truncate(4);
    c
}

/// Slow frames closer together than this are felt as one hitch.
const TOGETHER: f64 = 0.15;
/// How long before pressing the key a stutter may have been.
const REACTION: f64 = 2.5;

/// `play` tells whether a moment belongs to the play time.
pub fn stutters(r: &Recording, play: impl Fn(f64) -> bool) -> Vec<Stutter> {
    let n = Normal::of(r);
    let mut out: Vec<Stutter> = Vec::new();
    let mut last_end = f64::MIN;
    let hz = screen_hz(r);
    let behind = |t: f64| r.timeline.get(r.timeline.partition_point(|s| s.t < t)).or(r.timeline.last()).is_some_and(|s| !s.focused);
    for (i, sp) in r.spikes.iter().enumerate() {
        // A screen can only show pictures at its own beat. Missing a single one is no hitch. And
        // while the game is not in front, its window may be covered: Windows shows no pictures then.
        let missed_one = hz > 0.0 && sp.ms - sp.normal_ms < 1300.0 / hz;
        if !play(sp.t) || (sp.screen && (missed_one || behind(sp.t))) {
            continue;
        }
        let start = sp.t - sp.ms as f64 / 1000.0;
        let extra = (sp.ms - sp.normal_ms).max(0.0);
        let causes = explain(sp, &n, r);
        match out.last_mut() {
            Some(s) if start - last_end < TOGETHER => {
                // The causes count by the time they cost.
                let total = s.extra_ms + extra;
                s.causes.iter_mut().for_each(|c| c.1 *= s.extra_ms / total);
                for (cause, share) in causes {
                    put(&mut s.causes, cause, share * extra / total);
                }
                s.causes.sort_by(|a, b| b.1.total_cmp(&a.1));
                if sp.ms > s.worst_ms {
                    s.worst_ms = sp.ms;
                    s.spike = i;
                }
                s.extra_ms = total;
                s.frames += 1;
            }
            _ => out.push(Stutter {
                t: sp.t,
                worst_ms: sp.ms,
                extra_ms: extra,
                normal_ms: sp.normal_ms,
                frames: 1,
                causes,
                spike: i,
                marked: false,
            }),
        }
        last_end = sp.t;
    }
    // Many slow frames in a row are a lower frame rate, not a hitch.
    out.retain(|s| s.frames < 12 || s.worst_ms > s.normal_ms * 4.0);
    for m in &r.marks {
        let before = out.iter_mut().filter(|s| s.t <= *m && *m - s.t < REACTION);
        if let Some(s) = before.max_by(|a, b| a.extra_ms.total_cmp(&b.extra_ms)) {
            s.marked = true;
        }
    }
    out
}

pub fn groups(list: &[Stutter]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for s in list {
        let share = s.causes.first().map_or(0.0, |c| c.1);
        match out.iter_mut().find(|g| g.cause == *s.cause()) {
            Some(g) => {
                g.count += 1;
                g.extra_ms += s.extra_ms;
                g.worst_ms = g.worst_ms.max(s.worst_ms);
                g.sure += share;
                g.times.push(s.t);
            }
            None => out.push(Group { cause: s.cause().clone(), count: 1, extra_ms: s.extra_ms, worst_ms: s.worst_ms, sure: share, times: vec![s.t] }),
        }
    }
    for g in &mut out {
        g.sure /= g.count as f32;
    }
    out.sort_by(|a, b| b.extra_ms.total_cmp(&a.extra_ms));
    out
}

/// Do these moments come at a steady beat? Returns the seconds between them.
pub fn rhythm(times: &[f64]) -> Option<f64> {
    if times.len() < 5 {
        return None;
    }
    let gaps: Vec<f32> = times.windows(2).map(|w| (w[1] - w[0]) as f32).collect();
    let mid = median(&gaps);
    if mid < 0.4 {
        return None;
    }
    // One missed beat makes a gap of twice the length.
    let fits = |g: f32| {
        let k = (g / mid).round();
        (1.0..=3.0).contains(&k) && (g / k / mid - 1.0).abs() < 0.08
    };
    let good: Vec<f32> = gaps.iter().copied().filter(|g| fits(*g)).map(|g| g / (g / mid).round()).collect();
    (good.len() * 10 >= gaps.len() * 8).then(|| mean(good) as f64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An ordinary frame: 10 ms, of which 4 run and 6 wait for the limiter.
    fn normal() -> Breakdown {
        let mut b = Breakdown { len_ms: 10.0, game_cpu_ms: 6.0, other_cpu_ms: 5.0, ..Default::default() };
        b.trail = Trail { len_ms: 10.0, run_ms: 4.0, pause_ms: 6.0, ..Default::default() };
        b.trail.modules = vec![Share { name: "game.exe".into(), ms: 3.0 }, Share { name: "nvwgf2umx.dll".into(), ms: 1.0 }];
        b
    }

    fn rec() -> Recording {
        Recording { normal: vec![normal(); 5], ..Default::default() }
    }

    fn spike(ms: f32, set: impl Fn(&mut Breakdown)) -> Spike {
        let mut b = normal();
        b.len_ms = ms;
        b.trail.len_ms = ms;
        set(&mut b);
        Spike { t: 1.0, ms, normal_ms: 10.0, b, ..Default::default() }
    }

    fn top(s: &Spike, r: &Recording) -> (Cause, f32) {
        explain(s, &Normal::of(r), r)[0].clone()
    }

    #[test]
    fn a_driver_that_waits_by_asking() {
        // The card needs 80 ms, and the driver spends that time asking whether it is done.
        let mut r = rec();
        r.normal.iter_mut().for_each(|n| n.gpu_ms = 2.0);
        let share = |name: &str, ms: f32| Share { name: name.into(), ms };
        let slow = |gpu: f32| {
            spike(81.0, |b| {
                b.gpu_ms = gpu;
                b.trail.pause_ms = 0.0;
                b.trail.run_ms = 77.0;
                b.trail.starved_ms = 4.0;
                b.trail.modules = vec![share("ntoskrnl.exe", 33.0), share("ntdll.dll", 30.0), share("nvwgf2umx.dll", 11.0), share("game.exe", 3.0)];
            })
        };
        assert_eq!(top(&slow(80.5), &r).0, Cause::GpuWork);
        assert!(top(&slow(80.5), &r).1 > 0.9);
        // With the card idle it is the driver's own work.
        assert_eq!(top(&slow(3.0), &r).0, Cause::DriverWork);
        // The samples may all miss the driver. But if it is the game's code, then the game is at work.
        let run = |modules: &[(&str, f32)]| {
            let mut s = slow(80.5);
            s.b.trail.modules = modules.iter().map(|m| share(m.0, m.1)).collect();
            s
        };
        assert_eq!(top(&run(&[("ntdll.dll", 50.0), ("ntoskrnl.exe", 28.0)]), &r).0, Cause::GpuWork);
        assert_eq!(top(&run(&[]), &r).0, Cause::GpuWork);
        assert_eq!(top(&run(&[("game.exe", 60.0), ("ntdll.dll", 18.0)]), &r).0, Cause::GameWork);
    }

    #[test]
    fn a_picture_that_comes_late_on_the_screen() {
        let mut r = rec();
        r.system.displays.push(DisplayInfo { hz: 60.0, max_hz: 60.0, primary: true, ..Default::default() });
        let mut s = spike(50.0, |b| b.trail.pause_ms = 48.0);
        s.screen = true;
        assert_eq!(top(&s, &r).0, Cause::Screen);
        r.spikes = vec![s.clone()];
        assert_eq!(stutters(&r, |_| true).len(), 1);
        // Another window lies on top of the game.
        r.timeline = vec![Second { t: 2.0, focused: false, ..Default::default() }];
        assert!(stutters(&r, |_| true).is_empty());
        r.timeline[0].focused = true;
        assert_eq!(stutters(&r, |_| true).len(), 1);
        // One missed refresh of a slow screen is no hitch.
        r.spikes[0].ms = r.spikes[0].normal_ms + 16.7;
        assert!(stutters(&r, |_| true).is_empty());
    }

    #[test]
    fn pictures_that_windows_left_out() {
        let mut r = rec();
        r.frames = (0..600).map(|i| Frame { t: i as f64 * 0.01, ms: 10.0, gpu_ms: 9.5, ..Default::default() }).collect();
        // The card never rests, but half a second long no new picture appears.
        let mut s = spike(500.0, |b| {
            b.gpu_ms = 498.0;
            b.trail.pause_ms = 0.0;
            b.trail.gpu_ms = 495.0;
        });
        s.t = 3.0;
        s.screen = true;
        assert_eq!(top(&s, &r).0, Cause::Screen);
        // Now one of them really was that heavy.
        r.frames[260].gpu_ms = 480.0;
        assert_eq!(top(&s, &r).0, Cause::GpuWork);
    }

    #[test]
    fn a_guest_on_the_card() {
        let mut r = rec();
        let used = |guest: f32, len: f32| {
            let others = vec![Share { name: "dwm.exe".into(), ms: len * 0.03 }, Share { name: "obs64.exe".into(), ms: guest }];
            Some(CardUse { len_ms: len, game_ms: len * 0.5, others, ..Default::default() })
        };
        r.timeline = (1..=9).map(|t| Second { t: t as f64, card: used(20.0, 1000.0), ..Default::default() }).collect();
        let slow = |guest: f32| {
            let mut s = spike(60.0, |b| {
                b.gpu_ms = 59.0;
                b.trail.pause_ms = 0.0;
                b.trail.gpu_ms = 56.0;
            });
            s.card = used(guest, 200.0);
            s
        };
        assert_eq!(top(&slow(50.0), &r).0, Cause::GpuProgram("obs64.exe".into()));
        // Its usual amount explains nothing.
        assert_eq!(top(&slow(5.0), &r).0, Cause::GpuWork);
    }

    #[test]
    fn a_guest_that_is_always_there() {
        // Measured: the game needs 1.6 ms for a picture, and waits for one or two turns of the guest.
        let used = |len: f32, frames: f32, game: f32, guest: f32| Some(CardUse { len_ms: len, game_ms: game, frames, others: vec![Share { name: "guest.exe".into(), ms: guest }] });
        let mut r = rec();
        r.normal.iter_mut().for_each(|n| n.trail.gpu_ms = 10.0);
        r.timeline = (1..=9).map(|t| Second { t: t as f64, card: used(1000.0, 128.0, 200.0, 730.0), ..Default::default() }).collect();
        let slow = |ms: f32, card: Option<CardUse>| {
            let mut s = spike(ms, |b| {
                b.gpu_ms = ms;
                b.trail.pause_ms = 0.0;
                b.trail.gpu_ms = ms;
            });
            s.card = card;
            s
        };
        let (cause, share) = top(&slow(22.4, used(203.0, 26.0, 41.0, 144.0)), &r);
        assert_eq!(cause, Cause::GpuProgram("guest.exe".into()));
        assert!(share > 0.9);
        // Windows lost the guest's part of that moment. The trace only knows who had work waiting.
        let mut s = slow(56.6, used(402.0, 35.6, 57.0, 4.5));
        s.b.gpu_others = ["chat.exe", "guest.exe"].map(|n| Share { name: n.into(), ms: 55.0 }).to_vec();
        assert_eq!(top(&s, &r).0, Cause::GpuProgram("guest.exe".into()));
        // Here the picture itself was heavy, whoever else is there.
        assert_eq!(top(&slow(90.0, used(300.0, 26.0, 121.0, 160.0)), &r).0, Cause::GpuWork);

        // With 6 ms for each picture the accounting is too coarse for one hitch of 9 ms, so all of
        // them are judged together. Measured again:
        r.timeline = (1..=9).map(|t| Second { t: t as f64, card: used(1000.0, 89.0, 545.0, 414.0), ..Default::default() }).collect();
        let some = |own: [f32; 4]| own.map(|o| slow(19.0, used(203.0, 17.5, 107.2 + o, 88.0))).to_vec();
        r.spikes = some([-8.2, 2.2, 6.2, 4.9]);
        assert!(r.spikes.iter().all(|s| top(s, &r).0 == Cause::GpuProgram("guest.exe".into())));
        r.spikes = some([4.0, 14.0, 7.5, 9.5]);
        assert!(r.spikes.iter().all(|s| top(s, &r).0 == Cause::GpuWork));
    }

    #[test]
    fn game_code_and_shaders() {
        let r = rec();
        let s = spike(90.0, |b| {
            b.trail.run_ms = 84.0;
            b.trail.modules = vec![Share { name: "game.exe".into(), ms: 80.0 }, Share { name: "nvwgf2umx.dll".into(), ms: 4.0 }];
        });
        let (c, share) = top(&s, &r);
        assert_eq!(c, Cause::GameWork);
        assert!(share > 0.9);

        let s = spike(90.0, |b| {
            b.trail.run_ms = 84.0;
            b.trail.modules = vec![Share { name: "nvgpucomp64.dll".into(), ms: 70.0 }, Share { name: "game.exe".into(), ms: 14.0 }];
        });
        assert_eq!(top(&s, &r).0, Cause::Shaders);

        // The code sits in a file nobody knows, but Direct3D says what it was doing.
        let s = spike(90.0, |b| {
            b.trail.run_ms = 84.0;
            b.shader_ms = 75.0;
            b.trail.modules = vec![Share { name: "game.exe".into(), ms: 84.0 }];
        });
        let (c, share) = top(&s, &r);
        assert_eq!(c, Cause::Shaders);
        assert!((share - 0.93).abs() < 0.03, "{share}");
    }

    #[test]
    fn data_and_memory() {
        let mut r = rec();
        let s = spike(80.0, |b| b.trail.disk_ms = 70.0);
        assert_eq!(top(&s, &r).0, Cause::Loading);
        let s = spike(80.0, |b| {
            b.trail.disk_ms = 70.0;
            b.other_disk_mb = 300.0;
            b.disk_mb = 2.0;
            b.disk_others = vec![Share { name: "qbittorrent.exe".into(), ms: 290.0 }];
        });
        assert_eq!(top(&s, &r).0, Cause::DiskBusy("qbittorrent.exe".into()));
        let s = spike(80.0, |b| b.trail.paging_ms = 70.0);
        assert_eq!(top(&s, &r).0, Cause::Loading);
        r.timeline = vec![Second { t: 2.0, ram_used_mb: 15_800.0, ram_avail_mb: 200.0, ..Default::default() }];
        assert_eq!(top(&s, &r).0, Cause::MemoryFull);
    }

    #[test]
    fn others_and_drivers() {
        let r = rec();
        let s = spike(60.0, |b| {
            b.trail.starved_ms = 50.0;
            b.other_cpu_ms = 900.0;
            b.others = vec![Share { name: "hog.exe".into(), ms: 880.0 }];
        });
        assert_eq!(top(&s, &r).0, Cause::Background("hog.exe".into()));
        let s = spike(60.0, |b| {
            b.trail.starved_ms = 50.0;
            b.game_cpu_ms = 900.0;
        });
        assert_eq!(top(&s, &r).0, Cause::CpuFull);
        let s = spike(60.0, |b| {
            b.trail.run_ms = 54.0;
            b.driver_ms = 48.0;
            b.drivers = vec![DriverUse { name: "ndis.sys".into(), total_ms: 47.0, max_ms: 12.0, count: 9 }];
            b.trail.modules = vec![Share { name: "ndis.sys".into(), ms: 48.0 }, Share { name: "game.exe".into(), ms: 6.0 }];
        });
        assert_eq!(top(&s, &r).0, Cause::Driver("ndis.sys".into()));
    }

    #[test]
    fn graphics_card() {
        let mut r = rec();
        let s = spike(60.0, |b| b.trail.gpu_ms = 55.0);
        assert_eq!(top(&s, &r).0, Cause::GpuWork);
        r.game.gpu = Some(0);
        r.system.gpus = vec![GpuInfo { vram_mb: 8000.0, ..Default::default() }];
        r.timeline = vec![Second { t: 2.0, gpus: vec![GpuSample { vram_used_mb: 7950.0, core_mhz: 2000.0, ..Default::default() }], ..Default::default() }];
        assert_eq!(top(&s, &r).0, Cause::VramFull);
        let s = spike(60.0, |b| {
            b.trail.gpu_other_ms = 50.0;
            b.gpu_others = vec![Share { name: "obs64.exe".into(), ms: 50.0 }];
        });
        assert_eq!(top(&s, &r).0, Cause::GpuProgram("obs64.exe".into()));
    }

    #[test]
    fn close_frames_make_one_stutter() {
        let mut r = rec();
        let mk = |t: f64, ms: f32, run: bool| {
            let mut s = spike(ms, |b| if run { b.trail.run_ms = ms - 6.0 } else { b.trail.disk_ms = ms - 10.0 });
            s.t = t;
            s
        };
        r.spikes = vec![mk(1.0, 40.0, true), mk(1.08, 70.0, false), mk(5.0, 30.0, true)];
        r.marks = vec![2.1];
        let s = stutters(&r, |_| true);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].frames, s[0].spike, s[0].worst_ms), (2, 1, 70.0));
        assert_eq!(*s[0].cause(), Cause::Loading);
        assert!(s[0].marked && !s[1].marked);
        assert!((s[0].causes.iter().map(|c| c.1).sum::<f32>() - 1.0).abs() < 0.01);
        let g = groups(&s);
        assert_eq!((g[0].cause.clone(), g[1].cause.clone()), (Cause::Loading, Cause::GameWork));
    }

    #[test]
    fn beats() {
        let t: Vec<f64> = (0..8).map(|i| i as f64 * 2.0 + if i % 2 == 0 { 0.03 } else { 0.0 }).collect();
        assert!((rhythm(&t).unwrap() - 2.0).abs() < 0.05);
        assert_eq!(rhythm(&[1.0, 2.5, 3.0, 7.0, 7.9, 12.0]), None);
        assert_eq!(rhythm(&[1.0, 2.0, 3.0]), None);
        // One beat is missing.
        assert!((rhythm(&[0.0, 5.0, 10.0, 20.0, 25.0, 30.0]).unwrap() - 5.0).abs() < 0.01);
    }
}
