//! Sets of time spans: "when was the graphics card busy", "when was a thread running" and what
//! the two have in common.

/// Time spans, sorted, not touching or overlapping. Times are in any whole-number unit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spans(Vec<(i64, i64)>);

impl Spans {
    /// Builds a clean set from spans in any order, cut to the window `lo..hi`.
    pub fn new(items: impl IntoIterator<Item = (i64, i64)>, lo: i64, hi: i64) -> Spans {
        let mut v: Vec<(i64, i64)> =
            items.into_iter().map(|(a, b)| (a.max(lo), b.min(hi))).filter(|(a, b)| a < b).collect();
        v.sort_unstable();
        let mut out: Vec<(i64, i64)> = Vec::with_capacity(v.len());
        for (a, b) in v {
            match out.last_mut() {
                Some(l) if a <= l.1 => l.1 = l.1.max(b),
                _ => out.push((a, b)),
            }
        }
        Spans(out)
    }

    /// Joins spans that are at most `gap` apart.
    pub fn bridged(&self, gap: i64) -> Spans {
        let mut out: Vec<(i64, i64)> = Vec::with_capacity(self.0.len());
        for &(a, b) in &self.0 {
            match out.last_mut() {
                Some(l) if a - l.1 <= gap => l.1 = b,
                _ => out.push((a, b)),
            }
        }
        Spans(out)
    }

    /// The span that was open just before `t`, or that ended at most `slack` earlier.
    pub fn at(&self, t: i64, slack: i64) -> Option<(i64, i64)> {
        let i = self.0.partition_point(|s| s.0 < t);
        self.0.get(i.checked_sub(1)?).copied().filter(|s| s.1 + slack >= t)
    }

    /// Was something going on at `t`, or until just before it?
    pub fn near_end(&self, t: i64, slack: i64) -> bool {
        self.at(t, slack).is_some()
    }

    pub fn whole(lo: i64, hi: i64) -> Spans {
        if lo < hi { Spans(vec![(lo, hi)]) } else { Spans::default() }
    }

    pub fn total(&self) -> i64 {
        self.0.iter().map(|(a, b)| b - a).sum()
    }

    pub fn longest(&self) -> i64 {
        self.0.iter().map(|(a, b)| b - a).max().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (i64, i64)> + '_ {
        self.0.iter().copied()
    }

    pub fn union(&self, other: &Spans) -> Spans {
        Spans::new(self.iter().chain(other.iter()), i64::MIN, i64::MAX)
    }

    pub fn intersect(&self, other: &Spans) -> Spans {
        let (mut i, mut j) = (0, 0);
        let mut out = Vec::new();
        while i < self.0.len() && j < other.0.len() {
            let (a, b) = (self.0[i].0.max(other.0[j].0), self.0[i].1.min(other.0[j].1));
            if a < b {
                out.push((a, b));
            }
            if self.0[i].1 < other.0[j].1 { i += 1 } else { j += 1 }
        }
        Spans(out)
    }

    /// Everything in `self` that is not in `other`.
    pub fn minus(&self, other: &Spans) -> Spans {
        let mut out = Vec::new();
        let mut j = 0;
        for &(mut a, b) in &self.0 {
            while j < other.0.len() && other.0[j].1 <= a {
                j += 1;
            }
            let mut k = j;
            while k < other.0.len() && other.0[k].0 < b {
                if other.0[k].0 > a {
                    out.push((a, other.0[k].0));
                }
                a = a.max(other.0[k].1);
                k += 1;
            }
            if a < b {
                out.push((a, b));
            }
        }
        Spans(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[(i64, i64)]) -> Spans {
        Spans::new(v.iter().copied(), -1000, 1000)
    }

    #[test]
    fn bridges_small_gaps_and_finds_spans() {
        let a = s(&[(0, 10), (12, 20), (30, 40)]);
        assert_eq!(a.bridged(2), s(&[(0, 20), (30, 40)]));
        assert_eq!(a.at(10, 0), Some((0, 10)));
        assert_eq!(a.at(12, 2), Some((0, 10)));
        assert_eq!(a.at(12, 1), None);
        assert_eq!(a.at(0, 5), None);
        assert_eq!(a.at(43, 3), Some((30, 40)));
    }

    #[test]
    fn joins_and_cuts() {
        let a = Spans::new([(5, 9), (0, 3), (2, 4), (4, 5), (20, 40), (7, 7)], 1, 30);
        assert_eq!(a.0, vec![(1, 9), (20, 30)]);
        assert_eq!(a.total(), 18);
        assert_eq!(a.longest(), 10);
    }

    #[test]
    fn set_arithmetic() {
        let a = s(&[(0, 10), (20, 30)]);
        let b = s(&[(5, 22), (25, 26), (29, 50)]);
        assert_eq!(a.intersect(&b).0, vec![(5, 10), (20, 22), (25, 26), (29, 30)]);
        assert_eq!(a.minus(&b).0, vec![(0, 5), (22, 25), (26, 29)]);
        assert_eq!(a.union(&b).0, vec![(0, 50)]);
        assert_eq!(a.minus(&s(&[])), a);
        assert!(s(&[]).minus(&a).is_empty());
    }

    /// Checks the set operations against a plain yes/no array on many made-up inputs.
    #[test]
    fn agrees_with_brute_force() {
        let mut seed = 12345u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..500 {
            let mut make = || {
                let n = rnd(8);
                (0..n).map(|_| { let a = rnd(60) as i64; (a, a + rnd(15) as i64) }).collect::<Vec<_>>()
            };
            let (x, y) = (make(), make());
            let (a, b) = (Spans::new(x.clone(), 0, 64), Spans::new(y.clone(), 0, 64));
            let has = |v: &[(i64, i64)], t: i64| v.iter().any(|(p, q)| *p <= t && t < *q);
            let count = |f: &dyn Fn(i64) -> bool| (0..64).filter(|t| f(*t)).count() as i64;
            assert_eq!(a.union(&b).total(), count(&|t| has(&x, t) || has(&y, t)));
            assert_eq!(a.intersect(&b).total(), count(&|t| has(&x, t) && has(&y, t)));
            assert_eq!(a.minus(&b).total(), count(&|t| has(&x, t) && !has(&y, t)));
        }
    }
}
