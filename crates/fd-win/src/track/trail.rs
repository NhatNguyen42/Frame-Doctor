//! Finds what a frame was really held up by.
//!
//! Starting at the moment a frame was handed over, this walks back in time. While the thread ran,
//! the time belongs to its code. Where it waited, the trail jumps to whoever ended the wait: another
//! thread of the game, the graphics card, a disk, a timer. What remains is the chain of things the
//! frame depended on; work that merely happened at the same time is not on it.

use fd_core::intervals::Spans;

use crate::util::FastMap;

#[derive(Clone, Copy, Debug, Default)]
pub struct Wait {
    pub from: i64,
    /// When the thread was allowed to run again; until `to` it waited for a free core.
    pub ready: i64,
    pub to: i64,
    pub tid: u32,
    pub waker: u32,
    /// Program of the waker, and where the waker's code begins. Noted at that moment, because Windows
    /// soon gives the number of a finished thread to a new one.
    pub owner: u32,
    pub code: u64,
    /// Core on which it was woken.
    pub cpu: u16,
    pub reason: u8,
    pub by_driver: bool,
}

/// What kind of interrupt ended a wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Not known yet: the interrupt was still being handled when the frame was looked at.
    Unknown,
    Timer,
    Graphics,
    Storage,
    /// Some other driver, by the address of its routine.
    Driver(u64),
}

/// Whose thread ended a wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Unknown,
    /// Windows' compositor, which puts all windows together once per refresh.
    Compositor,
    /// A thread that Windows' graphics or storage part runs for itself.
    Graphics,
    Storage,
    Program(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Code of this thread was running.
    Run(u32),
    /// This thread could have run, but every core was taken.
    Starved(u32),
    Gpu,
    /// The card was busy with another program's work.
    GpuOther,
    Disk,
    Paging,
    /// A timer or the screen's next refresh: the frame rate is being held on purpose.
    Pause,
    Program(u32),
    Driver(u64),
    Unknown,
}

/// What a wait was for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum For {
    /// The game's own work on the graphics card.
    Card,
    /// The screen, which takes a finished picture at its next refresh.
    Screen,
    Other(Kind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub from: i64,
    pub to: i64,
    pub kind: Kind,
}

pub struct Input<'a> {
    pub lo: i64,
    pub hi: i64,
    /// `hi` is the moment a picture appeared on the screen, not the moment it was handed over.
    pub screen: bool,
    /// The thread that hands frames over.
    pub presenter: u32,
    /// For every thread of the game, when it ran, oldest first.
    pub runs: &'a FastMap<u32, Vec<(i64, i64)>>,
    pub waits: &'a FastMap<u32, Vec<Wait>>,
    /// When memory was read back from disk, per thread.
    pub faults: &'a FastMap<u32, Vec<(i64, i64)>>,
    /// The game's work on the graphics card, with hairline gaps closed.
    pub gpu: &'a Spans,
    /// When the pieces of that work were finished, oldest first.
    pub done: &'a [i64],
    pub gpu_other: &'a Spans,
    pub disk: &'a Spans,
    /// Calls in which the presenting thread kept asking the card whether it is done, instead of
    /// sleeping until then. Oldest first.
    pub asking: &'a [(i64, i64)],
    pub source: &'a dyn Fn(u16, i64) -> Source,
    pub who: &'a dyn Fn(&Wait) -> Who,
    /// A third of a millisecond: longest delay between a finish line and the thread hearing of it.
    pub slack: i64,
}

const SLEEP: [u8; 2] = [4, 11];

fn last_before<T: Copy>(v: Option<&[T]>, t: i64, start: impl Fn(&T) -> i64) -> Option<T> {
    let v = v?;
    let i = v.partition_point(|x| start(x) < t);
    v.get(i.checked_sub(1)?).copied()
}

impl Input<'_> {
    fn running(&self, tid: u32, t: i64) -> Option<(i64, i64)> {
        last_before(self.runs.get(&tid).map(|v| &v[..]), t, |r| r.0).filter(|r| r.1 >= t)
    }

    /// A thread of the game that was running at `t`, other than `not`.
    fn anyone_running(&self, t: i64, not: u32) -> Option<u32> {
        if not != self.presenter && self.running(self.presenter, t).is_some() {
            return Some(self.presenter);
        }
        let mut best = None;
        for (tid, _) in self.runs.iter().filter(|(tid, _)| **tid != not) {
            if let Some(r) = self.running(*tid, t)
                && best.is_none_or(|(len, _)| t - r.0 > len)
            {
                best = Some((t - r.0, *tid));
            }
        }
        best.map(|b| b.1)
    }

    /// The game's last piece of work on the card that was finished at `t` or before. The news can be
    /// logged a moment after the thread has already heard of it.
    fn finished(&self, t: i64) -> Option<i64> {
        self.done.get(self.done.partition_point(|d| *d <= t + self.slack / 3).checked_sub(1)?).copied()
    }

    fn wait_was_for(&self, w: &Wait) -> For {
        if SLEEP.contains(&w.reason) {
            return For::Other(Kind::Pause);
        }
        let news = self.finished(w.ready).is_some_and(|d| d >= w.ready - self.slack);
        let card_or = |f: For| if news { For::Card } else { f };
        if w.by_driver {
            return match (self.source)(w.cpu, w.ready) {
                Source::Timer => For::Other(Kind::Pause),
                Source::Unknown => card_or(For::Other(Kind::Pause)),
                Source::Storage => For::Other(Kind::Disk),
                // Without news about our work, a graphics interrupt is the screen's refresh.
                Source::Graphics => card_or(For::Screen),
                Source::Driver(r) => For::Other(Kind::Driver(r)),
            };
        }
        let covered = |s: &Spans| s.intersect(&Spans::whole(w.from, w.ready)).total() * 2 > w.ready - w.from;
        if covered(self.disk) {
            return For::Other(Kind::Disk);
        }
        match (self.who)(w) {
            // It takes a picture only when the screen is ready for the next one.
            Who::Compositor => For::Screen,
            Who::Graphics => card_or(For::Screen),
            Who::Storage => For::Other(Kind::Disk),
            // Windows' own threads also pass on news from the graphics card.
            Who::Program(4) => card_or(For::Other(Kind::Program(4))),
            Who::Program(pid) => For::Other(Kind::Program(pid)),
            Who::Unknown => For::Other(Kind::Unknown),
        }
    }

    pub fn walk(&self) -> Vec<Seg> {
        let mut out: Vec<Seg> = Vec::new();
        let mut t = self.hi;
        let mut tid = self.presenter;
        let mut jumps = 0;
        let mut push = |from: i64, to: i64, kind: Kind| {
            let from = from.max(self.lo);
            if to > from {
                match out.last_mut() {
                    Some(l) if l.kind == kind && l.from == to => l.from = from,
                    _ => out.push(Seg { from, to, kind }),
                }
            }
            from
        };
        if self.screen {
            // The screen waits for the card, and the card for the game.
            let done = self.finished(t).unwrap_or(self.lo).min(t);
            t = push(done, t, Kind::Pause);
            if let Some(s) = self.gpu.at(t, self.slack) {
                t = push(s.0, t, Kind::Gpu);
            }
            tid = self.anyone_running(t, 0).unwrap_or(self.presenter);
        }
        for _ in 0..100_000 {
            if t <= self.lo {
                break;
            }
            if let Some(r) = self.running(tid, t) {
                jumps = 0;
                let asked = if tid == self.presenter { last_before(Some(self.asking), t + 1, |c| c.1).filter(|c| c.1 > r.0) } else { None };
                if let Some((_, done)) = asked
                    && let Some(s) = self.gpu.at(done, self.slack)
                {
                    push(done, t, Kind::Run(tid));
                    t = push(s.0, done, Kind::Gpu);
                    tid = self.anyone_running(t, 0).unwrap_or(self.presenter);
                    continue;
                }
                t = push(r.0, t, Kind::Run(tid));
                continue;
            }
            let waits = self.waits.get(&tid).map(|v| &v[..]);
            let Some(w) = last_before(waits, t, |w| w.from).filter(|w| w.to >= t) else {
                // A thread that did not exist yet, or events that got lost.
                if tid != self.presenter && jumps < 8 {
                    tid = self.presenter;
                    jumps += 1;
                    continue;
                }
                let run = last_before(self.runs.get(&tid).map(|v| &v[..]), t, |r| r.0).map_or(self.lo, |r| r.1);
                let wait = last_before(waits, t, |w| w.from).map_or(self.lo, |w| w.to);
                t = push(run.max(wait).min(t - 1), t, Kind::Unknown);
                jumps = 0;
                continue;
            };
            if t > w.ready {
                t = push(w.ready.max(w.from), t, Kind::Starved(tid));
                continue;
            }
            let fault = last_before(self.faults.get(&tid).map(|v| &v[..]), t, |f| f.0).is_some_and(|f| f.1 + self.slack >= w.ready || f.1 > t);
            if fault {
                t = push(w.from, t, Kind::Paging);
                jumps = 0;
                continue;
            }
            let ended_now = t == w.ready;
            if ended_now && !w.by_driver && w.waker != tid && jumps < 8 && self.running(w.waker, t).is_some() {
                tid = w.waker;
                jumps += 1;
                continue;
            }
            // Landed in the middle of a wait: someone else in the game was making the progress.
            if !ended_now
                && !SLEEP.contains(&w.reason)
                && jumps < 8
                && let Some(other) = self.anyone_running(t, tid)
            {
                tid = other;
                jumps += 1;
                continue;
            }
            jumps = 0;
            let kind = match self.wait_was_for(&w) {
                For::Other(kind) => kind,
                what => {
                    // The screen can only take what the card has finished: up to then it was the card.
                    if what == For::Screen {
                        let done = self.finished(t).unwrap_or(i64::MIN).min(t);
                        t = push(done.max(w.from), t, Kind::Pause);
                        if t <= w.from {
                            continue;
                        }
                    }
                    if let Some(s) = self.gpu.at(t, self.slack) {
                        t = push(s.0, t, Kind::Gpu);
                        // The card started when someone gave it work.
                        tid = self.anyone_running(t, 0).unwrap_or(self.presenter);
                        continue;
                    }
                    if let Some(s) = self.gpu_other.at(t, self.slack) {
                        // Our work stood in line behind another program's.
                        t = push(s.0.max(w.from), t, Kind::GpuOther);
                        continue;
                    }
                    Kind::Pause
                }
            };
            t = push(w.from, t, kind);
        }
        out.reverse();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: u32 = 1;
    const WORKER: u32 = 2;
    const DWM: u32 = 500;
    const CARD: u32 = 501;

    #[derive(Default)]
    struct Scene {
        runs: FastMap<u32, Vec<(i64, i64)>>,
        waits: FastMap<u32, Vec<Wait>>,
        faults: FastMap<u32, Vec<(i64, i64)>>,
        gpu: Vec<(i64, i64)>,
        gpu_other: Vec<(i64, i64)>,
        disk: Vec<(i64, i64)>,
        asking: Vec<(i64, i64)>,
        screen: bool,
    }

    impl Scene {
        fn run(mut self, tid: u32, a: i64, b: i64) -> Self {
            self.runs.entry(tid).or_default().push((a, b));
            self
        }
        fn wait(mut self, tid: u32, from: i64, ready: i64, to: i64, waker: u32) -> Self {
            self.waits.entry(tid).or_default().push(Wait { from, ready, to, tid, waker, by_driver: waker == 0, reason: 6, ..Default::default() });
            self
        }
        fn walk(&self, hi: i64, source: Source) -> Vec<(i64, i64, Kind)> {
            let whole = |v: &[(i64, i64)]| Spans::new(v.iter().copied(), 0, hi);
            let mut done: Vec<i64> = self.gpu.iter().map(|g| g.1).collect();
            done.sort_unstable();
            Input {
                lo: 0,
                hi,
                screen: self.screen,
                presenter: MAIN,
                runs: &self.runs,
                waits: &self.waits,
                faults: &self.faults,
                gpu: &whole(&self.gpu),
                done: &done,
                gpu_other: &whole(&self.gpu_other),
                disk: &whole(&self.disk),
                asking: &self.asking,
                source: &|_, _| source,
                who: &|w| match w.waker {
                    4 => Who::Program(4),
                    0..100 => Who::Program(77),
                    DWM => Who::Compositor,
                    CARD => Who::Graphics,
                    t => Who::Program(t),
                },
                slack: 3,
            }
            .walk()
            .into_iter()
            .map(|s| (s.from, s.to, s.kind))
            .collect()
        }
    }

    #[test]
    fn follows_the_thread_that_was_waited_for() {
        // The main thread hands a job to a worker, waits for it, and finishes the frame.
        let s = Scene::default().run(MAIN, 0, 20).wait(MAIN, 20, 80, 85, WORKER).run(MAIN, 85, 100).run(WORKER, 10, 90);
        let w = s.walk(100, Source::Timer);
        assert_eq!(
            w,
            [(0, 10, Kind::Run(MAIN)), (10, 80, Kind::Run(WORKER)), (80, 85, Kind::Starved(MAIN)), (85, 100, Kind::Run(MAIN))]
        );
    }

    #[test]
    fn stays_on_the_card_while_it_is_busy() {
        // The processor has long finished; every frame waits for the card, which never rests.
        let mut s = Scene::default();
        s.gpu.extend([(0, 48), (10, 98)]);
        let s = s.run(MAIN, 0, 20).wait(MAIN, 20, 49, 50, 0).run(MAIN, 50, 60).wait(MAIN, 60, 99, 99, 0).run(MAIN, 99, 100);
        assert_eq!(s.walk(100, Source::Graphics), [(0, 99, Kind::Gpu), (99, 100, Kind::Run(MAIN))]);
    }

    #[test]
    fn asking_the_card_again_and_again_is_waiting_for_it() {
        // The thread never sleeps: from 20 to 70 the driver asks whether the card is done.
        let mut s = Scene::default().run(MAIN, 0, 100);
        s.gpu.push((15, 71));
        s.asking.push((20, 70));
        assert_eq!(s.walk(100, Source::Timer), [(0, 15, Kind::Run(MAIN)), (15, 70, Kind::Gpu), (70, 100, Kind::Run(MAIN))]);
        // The same call seen from its very end.
        assert_eq!(s.walk(70, Source::Timer), [(0, 15, Kind::Run(MAIN)), (15, 70, Kind::Gpu)]);
    }

    #[test]
    fn an_interrupt_still_being_handled_may_be_the_card() {
        let mut s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 0).run(MAIN, 90, 100);
        assert_eq!(s.walk(100, Source::Unknown)[1], (10, 90, Kind::Pause));
        s.gpu.push((10, 89));
        assert_eq!(s.walk(100, Source::Unknown)[1], (10, 90, Kind::Gpu));
    }

    #[test]
    fn a_late_start_of_the_card_leads_back_to_the_processor() {
        let mut s = Scene::default();
        s.gpu.push((60, 90));
        let s = s.run(MAIN, 0, 62).wait(MAIN, 62, 91, 91, 0).run(MAIN, 91, 100);
        assert_eq!(s.walk(100, Source::Graphics), [(0, 60, Kind::Run(MAIN)), (60, 91, Kind::Gpu), (91, 100, Kind::Run(MAIN))]);
    }

    #[test]
    fn a_timer_is_a_pause_even_when_the_card_was_busy() {
        let mut s = Scene::default();
        s.gpu.push((5, 70));
        let s = s.run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 0).run(MAIN, 90, 100);
        assert_eq!(s.walk(100, Source::Timer), [(0, 10, Kind::Run(MAIN)), (10, 90, Kind::Pause), (90, 100, Kind::Run(MAIN))]);
    }

    #[test]
    fn waiting_for_the_screen_is_a_pause() {
        for waker in [DWM, CARD] {
            let s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, waker).run(MAIN, 90, 100);
            assert_eq!(s.walk(100, Source::Timer)[1], (10, 90, Kind::Pause));
        }
        let mut s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, CARD).run(MAIN, 90, 100);
        s.gpu.push((10, 89));
        assert_eq!(s.walk(100, Source::Timer)[1], (10, 90, Kind::Gpu));
        let s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 4).run(MAIN, 90, 100);
        assert_eq!(s.walk(100, Source::Timer)[1], (10, 90, Kind::Program(4)));
    }

    #[test]
    fn the_screen_takes_only_what_the_card_has_finished() {
        // The compositor lets the thread go on at 90, but the card needed until 75 for the picture.
        for (waker, source) in [(DWM, Source::Timer), (0, Source::Graphics)] {
            let mut s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, waker).run(MAIN, 90, 100);
            s.gpu.push((8, 75));
            assert_eq!(
                s.walk(100, source),
                [(0, 8, Kind::Run(MAIN)), (8, 75, Kind::Gpu), (75, 90, Kind::Pause), (90, 100, Kind::Run(MAIN))]
            );
        }
    }

    #[test]
    fn a_late_picture_leads_back_through_the_card() {
        // The game has long moved on when the screen gets the picture at 100.
        let mut s = Scene::default().run(MAIN, 0, 12).wait(MAIN, 12, 50, 50, 0).run(MAIN, 50, 100);
        s.screen = true;
        s.gpu.push((10, 95));
        assert_eq!(s.walk(100, Source::Timer), [(0, 10, Kind::Run(MAIN)), (10, 95, Kind::Gpu), (95, 100, Kind::Pause)]);
    }

    #[test]
    fn another_program_on_the_card_explains_nothing_by_itself() {
        // Another program keeps the card busy while a helper of the game sleeps.
        for source in [Source::Timer, Source::Unknown, Source::Graphics] {
            let mut s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 0).run(MAIN, 90, 100);
            s.gpu_other.push((0, 100));
            assert_eq!(s.walk(100, source)[1], (10, 90, Kind::Pause));
        }
        // Only when our own work had to stand in line behind it.
        let mut s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 0).run(MAIN, 90, 100);
        s.gpu_other.push((5, 60));
        s.gpu.push((60, 89));
        assert_eq!(s.walk(100, Source::Graphics)[1..3], [(10, 60, Kind::GpuOther), (60, 90, Kind::Gpu)]);
    }

    #[test]
    fn disk_and_paging_are_told_apart() {
        let s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 0).run(MAIN, 90, 100);
        assert_eq!(s.walk(100, Source::Storage)[1], (10, 90, Kind::Disk));
        let mut s = Scene::default().run(MAIN, 0, 10).wait(MAIN, 10, 90, 90, 0).run(MAIN, 90, 100);
        s.faults.insert(MAIN, vec![(9, 91)]);
        assert_eq!(s.walk(100, Source::Storage)[1], (10, 90, Kind::Paging));
    }

    #[test]
    fn a_loop_of_wakers_or_missing_events_cannot_hang_it() {
        let s = Scene::default().wait(MAIN, 10, 90, 90, WORKER).wait(WORKER, 5, 90, 95, MAIN).run(MAIN, 90, 100);
        let w = s.walk(100, Source::Timer);
        assert_eq!(w.last(), Some(&(90, 100, Kind::Run(MAIN))));
        assert_eq!(w.iter().map(|s| s.1 - s.0).sum::<i64>(), 100);
        assert_eq!(Scene::default().walk(100, Source::Timer), [(0, 100, Kind::Unknown)]);
    }

    #[test]
    fn a_new_helper_thread_leads_back_to_the_main_thread() {
        // The helper starts at 15, sleeps, and wakes the main thread.
        let s = Scene::default().run(MAIN, 0, 16).wait(MAIN, 16, 90, 90, WORKER).run(MAIN, 90, 100);
        let mut s = s.run(WORKER, 15, 20).run(WORKER, 88, 91);
        s.waits.entry(WORKER).or_default().push(Wait { from: 20, ready: 88, to: 88, tid: WORKER, by_driver: true, reason: 4, ..Default::default() });
        assert_eq!(
            s.walk(100, Source::Timer),
            [
                (0, 15, Kind::Run(MAIN)),
                (15, 20, Kind::Run(WORKER)),
                (20, 88, Kind::Pause),
                (88, 90, Kind::Run(WORKER)),
                (90, 100, Kind::Run(MAIN))
            ]
        );
    }
}
