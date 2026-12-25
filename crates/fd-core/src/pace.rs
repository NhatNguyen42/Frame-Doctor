//! Tells an ordinary frame from one the player would notice.

use std::collections::VecDeque;

/// Would a frame of `ms` stand out when frames normally take `normal`?
pub fn is_spike(ms: f32, normal: f32) -> bool {
    ms > normal * 1.8 && ms - normal > 6.0 + normal * 0.25
}

/// Keeps track of the normal frame time while frames come in.
#[derive(Clone, Debug, Default)]
pub struct Pace {
    recent: VecDeque<f32>,
    slow_run: Vec<f32>,
    scratch: Vec<f32>,
}

const WINDOW: usize = 120;
const WARM_UP: usize = 15;
/// After this many slow frames in a row the game simply runs slower now.
const NEW_LEVEL: usize = 12;

impl Pace {
    /// The middle frame time of the last moments, 0 while there is too little to go on.
    pub fn normal(&mut self) -> f32 {
        if self.recent.len() < WARM_UP {
            return 0.0;
        }
        self.scratch.clear();
        self.scratch.extend(self.recent.iter());
        let mid = self.scratch.len() / 2;
        *self.scratch.select_nth_unstable_by(mid, f32::total_cmp).1
    }

    /// Takes in one frame. Returns what was normal if this one stands out.
    pub fn push(&mut self, ms: f32) -> Option<f32> {
        let normal = self.normal();
        let spike = normal > 0.0 && is_spike(ms, normal);
        if spike {
            self.slow_run.push(ms);
            if self.slow_run.len() >= NEW_LEVEL {
                let (lo, hi) = self.slow_run.iter().fold((f32::MAX, 0f32), |(a, b), v| (a.min(*v), b.max(*v)));
                if hi < lo * 2.5 {
                    self.recent.clear();
                    self.recent.extend(self.slow_run.iter());
                }
                self.slow_run.clear();
            }
        } else {
            self.slow_run.clear();
        }
        self.recent.push_back(ms);
        if self.recent.len() > WINDOW {
            self.recent.pop_front();
        }
        spike.then_some(normal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_single_hitches_only() {
        let mut p = Pace::default();
        let mut hits = 0;
        for i in 0..1000 {
            let ms = if i % 200 == 199 { 40.0 } else { 6.9 + (i % 7) as f32 * 0.2 };
            if let Some(n) = p.push(ms) {
                hits += 1;
                assert!((6.5..8.5).contains(&n));
            }
        }
        assert_eq!(hits, 5);
    }

    #[test]
    fn a_lower_frame_rate_becomes_the_new_normal() {
        let mut p = Pace::default();
        for _ in 0..200 {
            p.push(5.0);
        }
        let flagged = (0..200).filter(|_| p.push(20.0).is_some()).count();
        assert!(flagged <= NEW_LEVEL, "{flagged}");
        assert_eq!(p.normal(), 20.0);
    }

    #[test]
    fn steady_low_fps_is_not_a_spike() {
        let mut p = Pace::default();
        assert_eq!((0..100).filter(|i| p.push(33.3 + (i % 3) as f32).is_some()).count(), 0);
    }
}
