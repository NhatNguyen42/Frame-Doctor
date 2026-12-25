//! The usual figures about a run: average FPS, lows, and how evenly the frames came.

use serde::{Deserialize, Serialize};

use crate::model::{Frame, PresentMode, Recording};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub frames: u32,
    /// Seconds of play that were counted.
    pub seconds: f32,
    pub fps: f32,
    /// Average FPS of the slowest 1 % of all frames.
    pub low1: f32,
    /// The same for the slowest 0.1 %; 0 when there are too few frames to say.
    pub low01: f32,
    pub median_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
    /// Graphics card time per frame.
    pub gpu_ms: f32,
    /// From handing the frame over until it was on the screen, middle value.
    pub latency_ms: f32,
    pub dropped: u32,
    /// Shares from 0 to 1.
    pub direct: f32,
    pub composed: f32,
    pub tearing: f32,
    pub vsync: f32,
    pub mode: PresentMode,
}

/// The middle value; 0 for an empty list.
pub fn median(v: &[f32]) -> f32 {
    percentile(v, 0.5)
}

pub fn percentile(v: &[f32], p: f64) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut v = v.to_vec();
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    *v.select_nth_unstable_by(i, f32::total_cmp).1
}

pub fn mean(v: impl IntoIterator<Item = f32>) -> f32 {
    let (mut s, mut n) = (0.0f64, 0u32);
    for x in v {
        s += x as f64;
        n += 1;
    }
    if n == 0 { 0.0 } else { (s / n as f64) as f32 }
}

/// FPS of the slowest `share` of the frames.
fn low(sorted_desc: &[f32], share: f64) -> f32 {
    let n = ((sorted_desc.len() as f64 * share).round() as usize).max(1).min(sorted_desc.len());
    let m = mean(sorted_desc[..n].iter().copied());
    if m > 0.0 { 1000.0 / m } else { 0.0 }
}

impl Stats {
    pub fn of(frames: &[Frame]) -> Stats {
        if frames.is_empty() {
            return Stats::default();
        }
        let n = frames.len() as f32;
        let mut ms: Vec<f32> = frames.iter().map(|f| f.ms).collect();
        ms.sort_unstable_by(|a, b| b.total_cmp(a));
        let sum: f64 = ms.iter().map(|m| *m as f64).sum();
        let share = |f: &dyn Fn(&Frame) -> bool| frames.iter().filter(|x| f(x)).count() as f32 / n;
        let shown: Vec<f32> = frames.iter().filter(|f| f.latency_ms > 0.0).map(|f| f.latency_ms).collect();
        let mut modes: Vec<(PresentMode, u32)> = Vec::new();
        for f in frames {
            match modes.iter_mut().find(|m| m.0 == f.mode) {
                Some(m) => m.1 += 1,
                None => modes.push((f.mode, 1)),
            }
        }
        Stats {
            frames: frames.len() as u32,
            seconds: (sum / 1000.0) as f32,
            fps: (n as f64 * 1000.0 / sum.max(1e-9)) as f32,
            low1: low(&ms, 0.01),
            low01: if frames.len() >= 1000 { low(&ms, 0.001) } else { 0.0 },
            median_ms: median(&ms),
            p99_ms: percentile(&ms, 0.99),
            max_ms: ms[0],
            gpu_ms: mean(frames.iter().map(|f| f.gpu_ms)),
            latency_ms: median(&shown),
            dropped: frames.iter().filter(|f| f.dropped).count() as u32,
            direct: share(&|f| f.mode.is_direct()),
            composed: share(&|f| f.mode.is_composed()),
            tearing: share(&|f| f.tearing),
            vsync: share(&|f| f.sync >= 1),
            mode: modes.into_iter().max_by_key(|m| m.1).map(|m| m.0).unwrap_or_default(),
        }
    }
}

/// Which seconds of a recording count: the ones in which the player was in the game.
pub fn seconds_in_game(r: &Recording) -> Vec<bool> {
    let focused = r.timeline.iter().filter(|s| s.focused).count();
    // A game that never had the focus (streamed, or a test) still deserves an answer.
    let all = focused * 4 < r.timeline.len();
    r.timeline.iter().map(|s| all || s.focused).collect()
}

/// The frames of those seconds.
pub fn frames_in_game(r: &Recording, counts: &[bool]) -> Vec<Frame> {
    let mut i = 0;
    r.frames
        .iter()
        .filter(|f| {
            while i < r.timeline.len() && r.timeline[i].t < f.t {
                i += 1;
            }
            counts.get(i).or(counts.last()).copied().unwrap_or(true)
        })
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_and_lows() {
        // 990 frames of 10 ms and ten of 100 ms.
        let mut f = vec![Frame { ms: 10.0, ..Default::default() }; 990];
        f.extend(vec![Frame { ms: 100.0, ..Default::default() }; 10]);
        let s = Stats::of(&f);
        assert_eq!(s.frames, 1000);
        assert!((s.fps - 1000.0 / 10.9).abs() < 0.01);
        assert!((s.low1 - 10.0).abs() < 0.01);
        assert!((s.low01 - 10.0).abs() < 0.01);
        assert_eq!(s.median_ms, 10.0);
        assert_eq!(s.max_ms, 100.0);
        assert_eq!(Stats::of(&[]), Stats::default());
    }
}
