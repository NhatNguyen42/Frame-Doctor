//! Who the graphics cards work for, by Windows' own accounting: the figures Task Manager shows.
//!
//! The event trace knows when each program had work on a card. When the card schedules its own work,
//! that includes work standing in line behind other programs. Only this accounting tells who really
//! got the time.

use std::collections::HashMap;

use fd_core::model::{CardUse, Share};

use crate::nt;
use crate::pdh::{Counter, Query};
use crate::util::{qpc_freq, qpc_now};

/// What each program used between two readings.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub from: i64,
    pub to: i64,
    /// (process, card, share of the time from 0 to 1)
    pub used: Vec<(u32, u64, f32)>,
}

pub struct CardMeter {
    query: Query,
    counter: Counter,
    last: i64,
    pub names: HashMap<u32, String>,
}

/// Takes `pid_1234_luid_0x00000000_0x0001D5F2_phys_0_eng_0_engtype_3D` apart.
fn parse(name: &str) -> Option<(u32, u64)> {
    let mut p = name.split('_');
    let mut after = |key: &str| p.by_ref().find(|x| x.eq_ignore_ascii_case(key)).is_some().then(|| p.next()).flatten();
    let pid = after("pid")?.parse().ok()?;
    let high = after("luid")?;
    let low = p.next()?;
    let hex = |s: &str| u64::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok();
    Some((pid, hex(high)? << 32 | hex(low)?))
}

impl CardMeter {
    pub fn new() -> Option<CardMeter> {
        let query = Query::new()?;
        let counter = query.add(r"\GPU Engine(*engtype_3D)\Utilization Percentage")?;
        query.collect();
        Some(CardMeter { query, counter, last: qpc_now(), names: HashMap::new() })
    }

    /// Time since the last reading, in seconds.
    pub fn age(&self) -> f64 {
        (qpc_now() - self.last) as f64 / qpc_freq() as f64
    }

    pub fn read(&mut self) -> Reading {
        let now = qpc_now();
        self.query.collect();
        let mut used: Vec<(u32, u64, f32)> = Vec::new();
        for (name, percent) in self.query.values(Some(self.counter)) {
            let share = (percent / 100.0) as f32;
            if share < 0.0005 {
                continue;
            }
            let Some((pid, card)) = parse(&name) else { continue };
            match used.iter_mut().find(|u| (u.0, u.1) == (pid, card)) {
                Some(u) => u.2 += share,
                None => used.push((pid, card, share)),
            }
            self.names.entry(pid).or_insert_with(|| match pid {
                0 | 4 => "System".into(),
                _ => nt::image_path(pid).and_then(|p| p.rsplit('\\').next().map(str::to_string)).unwrap_or_else(|| format!("process {pid}")),
            });
        }
        Reading { from: std::mem::replace(&mut self.last, now), to: now, used }
    }
}

/// The card on which this program works the most.
pub fn busiest_card(list: &[Reading], pid: u32) -> Option<u64> {
    let mut sums: HashMap<u64, f32> = HashMap::new();
    list.iter().flat_map(|r| &r.used).filter(|u| u.0 == pid).for_each(|u| *sums.entry(u.1).or_default() += u.2);
    sums.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|s| s.0)
}

/// Widens a stretch to the readings it touches. Windows books work when it is finished, so what
/// belongs to a moment can show up a little later.
pub fn widen(list: &[Reading], lo: i64, hi: i64) -> (i64, i64) {
    let i = list.partition_point(|r| r.to <= lo);
    list[i..].iter().take_while(|r| r.from < hi).fold((lo, hi), |w, r| (w.0.min(r.from), w.1.max(r.to)))
}

/// Adds up the readings between `lo` and `hi`.
pub fn card_use(list: &[Reading], lo: i64, hi: i64, card: u64, pid: u32, names: &HashMap<u32, String>) -> Option<CardUse> {
    let ms = 1000.0 / qpc_freq() as f64;
    let mut out = CardUse::default();
    let from = list.partition_point(|r| r.to <= lo);
    for r in list[from..].iter().take_while(|r| r.from < hi) {
        let len = ((r.to.min(hi) - r.from.max(lo)) as f64 * ms) as f32;
        out.len_ms += len;
        for u in r.used.iter().filter(|u| u.1 == card) {
            let used = u.2 * len;
            if u.0 == pid {
                out.game_ms += used;
                continue;
            }
            let name = names.get(&u.0).map_or("another program", |n| n);
            match out.others.iter_mut().find(|o| o.name == name) {
                Some(o) => o.ms += used,
                None => out.others.push(Share { name: name.to_string(), ms: used }),
            }
        }
    }
    out.others.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    let least = out.len_ms * 0.003;
    out.others.retain(|o| o.ms >= least);
    out.others.truncate(5);
    (out.len_ms > 0.0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_names() {
        assert_eq!(parse("pid_17180_luid_0x00000000_0x0001D5F2_phys_0_eng_0_engtype_3D"), Some((17180, 0x1D5F2)));
        assert_eq!(parse("pid_4_luid_0x00000001_0x00000002_phys_0_eng_13_engtype_3D"), Some((4, 1 << 32 | 2)));
        assert_eq!(parse("_Total"), None);
    }

    #[test]
    fn adds_up_the_readings_of_a_stretch() {
        let f = qpc_freq();
        let s = |x: f64| (x * f as f64) as i64;
        let list: Vec<Reading> = (0..10)
            .map(|i| Reading {
                from: s(i as f64 * 0.2),
                to: s((i + 1) as f64 * 0.2),
                used: vec![(7, 1, 0.5), (8, 1, if i == 4 { 0.4 } else { 0.1 }), (8, 2, 0.9), (9, 1, 0.1)],
            })
            .collect();
        let names: HashMap<u32, String> = [(8, "a.exe".to_string()), (9, "a.exe".into())].into();
        let u = card_use(&list, 0, s(1.0), 1, 7, &names).unwrap();
        assert!((u.len_ms - 1000.0).abs() < 0.1 && (u.game_ms - 500.0).abs() < 0.1, "{u:?}");
        // Two processes of one program are one program.
        assert_eq!(u.others.len(), 1);
        assert!((u.others[0].ms - 260.0).abs() < 0.1, "{u:?}");
        // A moment inside the fifth reading gets all of that reading.
        let (lo, hi) = widen(&list, s(0.85), s(0.95));
        let u = card_use(&list, lo, hi, 1, 7, &names).unwrap();
        assert!((u.len_ms - 200.0).abs() < 0.1 && (u.others[0].ms - 100.0).abs() < 0.1, "{u:?}");
        assert_eq!(card_use(&list, s(5.0), s(6.0), 1, 7, &names), None);
        assert_eq!(busiest_card(&list, 8), Some(2));
    }

    #[test]
    fn reads_this_pc() {
        let Some(mut m) = CardMeter::new() else { return };
        std::thread::sleep(std::time::Duration::from_millis(150));
        let r = m.read();
        assert!(r.to > r.from && r.used.iter().all(|u| u.2 >= 0.0 && m.names.contains_key(&u.0)), "{r:?}");
    }
}
