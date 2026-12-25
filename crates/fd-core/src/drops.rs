//! Stretches in which the game ran clearly slower than usual, and what changed.

use serde::{Deserialize, Serialize};

use crate::limits::{Limit, Limits, Moment, pinned};
use crate::model::*;
use crate::stats::{mean, median};
use crate::stutter::vram_full;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Why {
    /// The picture was harder work for the graphics card.
    HeavierPicture,
    /// The game itself had more to calculate.
    HeavierGame,
    /// Another program took the processor.
    Background(String),
    /// Another program took the graphics card.
    GpuProgram(String),
    GpuClock { from: f32, to: f32, heat: bool },
    CpuClock { from: f32, to: f32 },
    VramFull,
    MemoryFull,
    Loading,
    /// The game or a limiter held a lower rate, as in menus and cut-scenes.
    Held(f32),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drop {
    pub from: f64,
    pub to: f64,
    pub fps: f32,
    pub usual: f32,
    pub why: Why,
}

fn avg(s: &[&Second], f: impl Fn(&Second) -> f32) -> f32 {
    mean(s.iter().map(|s| f(s)))
}

/// Finds them. Only seconds with a verdict count, so loading and alt-tabbing are left out.
pub fn drops(r: &Recording, l: &Limits) -> Vec<Drop> {
    let fps: Vec<f32> = l.moments.iter().filter(|m| m.limit.is_some()).map(|m| m.fps).collect();
    if fps.len() < 8 {
        return Vec::new();
    }
    let usual = median(&fps);
    let slow = |m: &Moment| m.limit.is_some() && m.fps < usual * 0.72 && usual - m.fps > 8.0;

    let mut out = Vec::new();
    let mut i = 0;
    let steady: Vec<&Second> = l.moments.iter().zip(&r.timeline).filter(|(m, _)| m.limit.is_some() && m.fps > usual * 0.85).map(|(_, s)| s).collect();
    let fps_steady = mean(l.moments.iter().filter(|m| m.limit.is_some() && m.fps > usual * 0.85).map(|m| m.fps));
    while i < l.moments.len() {
        if !slow(&l.moments[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < l.moments.len() && (slow(&l.moments[i]) || (i + 1 < l.moments.len() && slow(&l.moments[i + 1]) && l.moments[i].limit.is_some())) {
            i += 1;
        }
        if i - start < 2 {
            continue;
        }
        let part: Vec<&Second> = r.timeline[start..i].iter().collect();
        let mean_fps = mean(l.moments[start..i].iter().map(|m| m.fps));
        let from = l.moments[start].t - 1.0;
        let to = l.moments[i - 1].t;
        let ms: Vec<f32> = r.frames.iter().filter(|f| f.t > from && f.t <= to).map(|f| f.ms).collect();
        out.push(Drop { from, to, fps: mean_fps, usual, why: reason(r, &part, &steady, &l.moments[start..i], &ms, mean_fps, fps_steady) });
    }
    out
}

fn reason(r: &Recording, part: &[&Second], steady: &[&Second], m: &[Moment], ms: &[f32], fps: f32, fps_steady: f32) -> Why {
    let count = |l: &[Limit]| m.iter().filter(|x| x.limit.is_some_and(|v| l.contains(&v))).count() * 2 > m.len();
    let threads = r.system.threads.max(1) as f32;
    let card = r.game.gpu;
    let gpu = |s: &Second| card.and_then(|c| s.gpus.get(c)).cloned().unwrap_or_default();
    if count(&[Limit::Cap]) {
        return Why::Held(1000.0 / pinned(ms).ms.max(0.01));
    }
    if count(&[Limit::Disk]) {
        return Why::Loading;
    }
    if count(&[Limit::Memory]) {
        return Why::MemoryFull;
    }
    if count(&[Limit::Gpu]) {
        let total = card.and_then(|c| r.system.gpus.get(c)).map_or(0.0, |g| g.vram_mb);
        if part.iter().filter(|s| vram_full(s, card, total)).count() * 2 > part.len() && !steady.iter().all(|s| vram_full(s, card, total)) {
            return Why::VramFull;
        }
        // Windows' own accounting says who really had the card; the trace also counts standing in line.
        let taken = |s: &Second| s.card.as_ref().map_or(s.b.frac(s.b.gpu_other_ms), |c| c.frac(c.others_ms()));
        if avg(part, taken) - avg(steady, taken) > 0.12 {
            let mut all: Vec<Share> = Vec::new();
            for s in part {
                merge_shares(&mut all, s.card.as_ref().map_or(&s.b.gpu_others, |c| &c.others));
            }
            return Why::GpuProgram(all.first().map_or(String::new(), |o| o.name.clone()));
        }
        let (was, now) = (avg(steady, |s| gpu(s).core_mhz), avg(part, |s| gpu(s).core_mhz));
        if was > 0.0 && now > 0.0 && now < was * 0.85 && fps_steady > 0.0 && fps / fps_steady > now / was * 0.7 {
            let heat = part.iter().any(|s| gpu(s).throttle & throttle::HEAT != 0);
            return Why::GpuClock { from: was, to: now, heat };
        }
        return Why::HeavierPicture;
    }
    let load = |s: &Second| s.b.other_cpu_ms / (s.b.len_ms.max(1.0) * threads);
    if count(&[Limit::Background]) || avg(part, load) - avg(steady, load) > 0.15 {
        let mut b = Breakdown::default();
        part.iter().for_each(|s| b.add(&s.b));
        return Why::Background(b.others.first().map_or(String::new(), |o| o.name.clone()));
    }
    if count(&[Limit::Cpu, Limit::CpuAll, Limit::Background]) {
        let (was, now) = (avg(steady, |s| s.cpu_mhz), avg(part, |s| s.cpu_mhz));
        if was > 0.0 && now > 0.0 && now < was * 0.85 {
            return Why::CpuClock { from: was, to: now };
        }
        return Why::HeavierGame;
    }
    Why::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::limits;
    use crate::limits::tests::second;

    /// Twenty seconds: seconds 11 to 14 differ from the rest.
    fn run(slow_fps: f32, usual: impl Fn(&mut Breakdown), slow: impl Fn(&mut Breakdown), touch: impl Fn(&mut Second)) -> Vec<Drop> {
        let mut r = Recording::default();
        r.system.threads = 16;
        r.game.gpu = Some(0);
        r.system.gpus = vec![GpuInfo { vram_mb: 8000.0, ..Default::default() }];
        let (mut t, mut i) = (0.0f64, 0);
        while t < 20.0 {
            let fps = if t > 10.0 && t < 14.0 { slow_fps } else { 100.0 };
            let ms = 1000.0 / fps * (1.0 + (((i * 7919) % 101) as f32 / 50.0 - 1.0) * 0.08);
            t += ms as f64 / 1000.0;
            i += 1;
            r.frames.push(Frame { t, ms, ..Default::default() });
        }
        r.timeline = (1..=20)
            .map(|s| {
                let odd = s > 10 && s <= 14;
                let mut x = second(s as f64, |b| if odd { slow(b) } else { usual(b) });
                x.gpus = vec![GpuSample { core_mhz: 2500.0, ..Default::default() }];
                x.cpu_mhz = 5000.0;
                if odd {
                    touch(&mut x);
                }
                x
            })
            .collect();
        let l = limits(&r, &[true; 20]);
        drops(&r, &l)
    }

    fn card(b: &mut Breakdown) {
        b.gpu_ms = 990.0;
        b.trail.gpu_ms = 980.0;
    }
    fn cpu(b: &mut Breakdown) {
        b.gpu_ms = 400.0;
        b.trail.run_ms = 980.0;
        b.game_cpu_ms = 2000.0;
    }

    #[test]
    fn heavier_scene_or_slower_clock() {
        let d = run(55.0, card, card, |_| {});
        assert_eq!(d.len(), 1);
        assert!((d[0].from - 10.0).abs() < 1.1 && (d[0].to - 14.0).abs() < 1.1, "{d:?}");
        assert_eq!(d[0].why, Why::HeavierPicture);
        let d = run(60.0, card, card, |s| {
            s.gpus[0].core_mhz = 1500.0;
            s.gpus[0].throttle = throttle::HEAT;
        });
        assert_eq!(d[0].why, Why::GpuClock { from: 2500.0, to: 1500.0, heat: true });
        assert_eq!(run(60.0, cpu, cpu, |_| {})[0].why, Why::HeavierGame);
        assert_eq!(run(60.0, cpu, cpu, |s| s.cpu_mhz = 3000.0)[0].why, Why::CpuClock { from: 5000.0, to: 3000.0 });
    }

    #[test]
    fn other_programs() {
        let d = run(
            60.0,
            cpu,
            |b| {
                cpu(b);
                b.other_cpu_ms = 13_500.0;
                b.others = vec![Share { name: "tiworker.exe".into(), ms: 9000.0 }];
            },
            |_| {},
        );
        assert_eq!(d[0].why, Why::Background("tiworker.exe".into()));
        let d = run(
            60.0,
            card,
            |b| {
                card(b);
                b.gpu_ms = 600.0;
                b.gpu_other_ms = 390.0;
                b.gpu_others = vec![Share { name: "obs64.exe".into(), ms: 390.0 }];
            },
            |_| {},
        );
        assert_eq!(d[0].why, Why::GpuProgram("obs64.exe".into()));
        // Standing in line together is not the same as taking the card away.
        let both = |b: &mut Breakdown| {
            card(b);
            b.gpu_other_ms = 900.0;
        };
        let d = run(60.0, card, both, |s| s.card = Some(CardUse { len_ms: 1000.0, game_ms: 960.0, others: vec![Share { name: "dwm.exe".into(), ms: 30.0 }], ..Default::default() }));
        assert_eq!(d[0].why, Why::HeavierPicture);
        let d = run(60.0, card, both, |s| s.card = Some(CardUse { len_ms: 1000.0, game_ms: 600.0, others: vec![Share { name: "chrome.exe".into(), ms: 380.0 }], ..Default::default() }));
        assert_eq!(d[0].why, Why::GpuProgram("chrome.exe".into()));
    }

    #[test]
    fn steady_play_has_no_drops() {
        assert!(run(100.0, cpu, cpu, |_| {}).is_empty());
    }
}
