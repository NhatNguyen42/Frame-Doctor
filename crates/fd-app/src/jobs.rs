//! Work the player starts from the check-up and preparation pages. Each runs beside the window and
//! reports back when it is done.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use fd_core::checkup::{Check, judge};
use fd_core::model::SystemInfo;
use fd_core::prep::{Before, Changes, Choice, Running};
use fd_core::report::Setting;
use fd_win::prep::{self, Closed, Session};
use fd_win::util::local_time;
use fd_win::{desk, facts, system};

use crate::engine::News;

/// How closing or slowing down one program went.
#[derive(Clone, Debug)]
pub struct Step {
    pub text: String,
    pub ok: bool,
    /// Can be ended by force if the player wants that.
    pub stubborn: Option<Running>,
}

pub enum Done {
    Checkup(Box<(SystemInfo, Vec<Check>)>),
    Programs(Vec<Running>),
    /// One step of the preparation is finished.
    Step(Step),
    Ready,
    Undone(Vec<String>),
    Memory { before: f32, after: f32 },
    Setting(Result<Before, String>),
    SettingBack(Setting, Result<(), String>),
    /// A recording to open, or none if the player changed their mind.
    File(Option<PathBuf>),
}

#[derive(Clone)]
pub struct Jobs {
    news: Sender<News>,
    wake: Arc<dyn Fn() + Send + Sync>,
    session: Arc<Mutex<Session>>,
    /// A copy that can be looked at while a job is busy.
    changes: Arc<Mutex<Changes>>,
}

/// What to do when getting ready.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub programs: Vec<(Running, Choice)>,
    pub fast_plan: bool,
    pub services: bool,
    pub memory: bool,
    pub cache: bool,
    /// The game and other programs whose memory is left alone.
    pub skip: Vec<u32>,
}

impl Jobs {
    pub fn new(news: Sender<News>, wake: impl Fn() + Send + Sync + 'static, folder: &std::path::Path) -> Jobs {
        let session = Session::open(folder);
        let changes = Arc::new(Mutex::new(session.changes.clone()));
        Jobs { news, wake: Arc::new(wake), session: Arc::new(Mutex::new(session)), changes }
    }

    pub fn changes(&self) -> Changes {
        self.changes.lock().unwrap().clone()
    }

    fn run(&self, name: &str, work: impl FnOnce(&Jobs) -> Option<Done> + Send + 'static) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            if let Some(d) = work(&me) {
                me.tell(d);
            }
        });
    }

    fn tell(&self, d: Done) {
        let _ = self.news.send(News::Job(d));
        (self.wake)();
    }

    fn with_session<R>(&self, f: impl FnOnce(&mut Session) -> R) -> R {
        let mut s = self.session.lock().unwrap();
        let r = f(&mut s);
        *self.changes.lock().unwrap() = s.changes.clone();
        r
    }

    /// Lets the player choose a recording that came from somewhere else.
    pub fn choose_recording(&self) {
        self.run("choose", |_| Some(Done::File(desk::choose_file("Open a recording", "Recordings of Frame Doctor (*.fdrec)", "*.fdrec"))));
    }

    /// The PC is being shut down. A job that is busy keeps its list for the next time.
    pub fn at_shutdown(&self) {
        if let Ok(mut s) = self.session.try_lock() {
            s.undo_lasting();
        }
    }

    pub fn checkup(&self) {
        self.run("checkup", |_| {
            let s = system::read();
            let f = facts::read(&s);
            Some(Done::Checkup(Box::new((s, judge(&f, &local_time)))))
        });
    }

    pub fn programs(&self, skip: Vec<u32>) {
        self.run("programs", move |_| Some(Done::Programs(prep::candidates(&skip))));
    }

    pub fn prepare(&self, p: Plan) {
        self.run("prepare", move |me| {
            let step = |text: String, ok: bool| me.tell(Done::Step(Step { text, ok, stubborn: None }));
            // Closing takes a while for each, mostly waiting. Slowing down first gives quick results.
            for (r, _) in p.programs.iter().filter(|x| x.1 == Choice::Slow) {
                let n = me.with_session(|s| s.slow(r));
                step(if n > 0 { format!("{} gets only what the game leaves over", r.name()) } else { format!("{} could not be slowed down", r.name()) }, n > 0);
            }
            for (r, _) in p.programs.iter().filter(|x| x.1 == Choice::Close) {
                let name = r.name();
                match me.with_session(|s| s.close(r)) {
                    Closed::Gone => step(format!("{name} is closed"), true),
                    Closed::Asks(_) => step(format!("{name} is asking you something. Look at its window"), false),
                    Closed::Stays => me.tell(Done::Step(Step { text: format!("{name} did not close"), ok: false, stubborn: Some(r.clone()) })),
                }
            }
            if p.services {
                let v = me.with_session(|s| s.pause_services());
                if !v.is_empty() {
                    step(format!("Paused: {}", v.join(", ")), true);
                }
            }
            if p.fast_plan {
                match me.with_session(|s| s.fast_plan()) {
                    Ok(true) => step("The power plan is set to full speed".into(), true),
                    Ok(false) => {}
                    Err(e) => step(format!("The power plan could not be changed: {e}"), false),
                }
            }
            if p.memory {
                let (a, b) = prep::free_ram(&p.skip, p.cache);
                step(memory_text(a, b), true);
            }
            Some(Done::Ready)
        });
    }

    pub fn end_now(&self, r: Running) {
        self.run("end", move |me| {
            let name = r.name();
            let (text, ok) = match me.with_session(|s| s.end_now(&r)) {
                Ok(()) => (format!("{name} was ended"), true),
                Err(e) => (format!("{name} could not be ended: {e}"), false),
            };
            Some(Done::Step(Step { text, ok, stubborn: None }))
        });
    }

    pub fn undo(&self, reopen: bool) {
        self.run("undo", move |me| Some(Done::Undone(me.with_session(|s| s.undo(reopen)))));
    }

    pub fn free_memory(&self, skip: Vec<u32>, cache: bool) {
        self.run("memory", move |_| {
            let (before, after) = prep::free_ram(&skip, cache);
            Some(Done::Memory { before, after })
        });
    }

    pub fn change(&self, s: Setting) {
        self.run("setting", move |_| Some(Done::Setting(prep::change(s))));
    }

    pub fn change_back(&self, b: Before) {
        self.run("setting", move |_| Some(Done::SettingBack(b.setting, prep::change_back(&b))));
    }
}

pub fn gb(mb: f32) -> String {
    if mb < 1000.0 { format!("{mb:.0} MB") } else { format!("{:.1} GB", mb / 1024.0) }
}

/// An honest result: sometimes there is nothing to gain.
pub fn memory_text(before: f32, after: f32) -> String {
    let more = after - before;
    if more >= 100.0 {
        format!("{} of RAM freed, {} are free now", gb(more), gb(after))
    } else {
        format!("There was hardly any RAM to free. {} are free", gb(after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    /// Everything a job says until its last word.
    fn hear(rx: &Receiver<News>) -> Vec<Done> {
        let mut v = Vec::new();
        while let Ok(News::Job(d)) = rx.recv_timeout(Duration::from_secs(20)) {
            let last = matches!(d, Done::Ready | Done::Undone(_));
            v.push(d);
            if last {
                break;
            }
        }
        v
    }

    #[test]
    fn prepares_only_what_the_plan_names_and_takes_it_back() {
        let dir = std::env::temp_dir().join(format!("fd-jobs-{}", std::process::id()));
        // Two programs of this test: one is slowed down, the other one is nobody's business.
        let start = || std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let (mut a, mut b) = (start(), start());
        let all = prep::running(&[], Duration::from_millis(50));
        let mut r = all.into_iter().find(|r| r.pids.iter().any(|p| p.0 == a.id())).unwrap();
        r.pids.retain(|p| p.0 == a.id());
        let (tx, rx) = channel();
        let jobs = Jobs::new(tx, || {}, &dir);
        jobs.prepare(Plan { programs: vec![(r, Choice::Slow)], ..Default::default() });
        let v = hear(&rx);
        assert!(matches!(&v[..], [Done::Step(s), Done::Ready] if s.ok && s.text.contains("gets only what the game leaves over")), "{} steps", v.len());
        let c = jobs.changes();
        assert_eq!(c.slowed.iter().map(|s| s.pid).collect::<Vec<_>>(), [a.id()]);
        assert!(c.closed.is_empty() && c.plan.is_none() && c.services.is_empty());
        assert_eq!(c.summary(), "1 slowed down");
        jobs.undo(true);
        assert!(matches!(&hear(&rx)[..], [Done::Undone(p)] if p.is_empty()));
        assert!(jobs.changes().is_empty());
        for p in [&mut a, &mut b] {
            assert!(p.try_wait().unwrap().is_none(), "still running");
            let _ = p.kill();
            let _ = p.wait();
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
