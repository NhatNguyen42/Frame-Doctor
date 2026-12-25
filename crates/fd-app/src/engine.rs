//! Runs everything that takes time away from the window: watching for games, recording, and putting
//! a report together. The window only asks and shows.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fd_core::model::{PresentMode, Recording, Second};
use fd_core::programs::looks_like_a_game;
use fd_core::report::{Report, diagnose};
use fd_win::desk::{Sound, play};
use fd_win::recorder::{Recorder, Watcher, stop_measuring};
use fd_win::{nt, prep, sensors, system, util, windows};

/// Name of the measurement in Windows, so that a leftover of a crash is found and replaced.
const TRACE: &str = "FrameDoctor";
/// Recordings end here at the latest.
const LONGEST: f64 = 20.0 * 60.0;
const SHORTEST: f64 = 2.0;

pub enum Ask {
    /// Record as soon as the game is in front.
    Start,
    /// Shortcut: start right now, or stop.
    Toggle,
    Stop,
    /// Stop without a report.
    Cancel,
    Mark,
    /// The player says which program is the game. None = find it again.
    Choose(Option<u32>),
    Options { length: u32, sounds: bool, ping: bool },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Opening,
    Watching,
    /// Waits for the game to come to the front.
    Armed,
    Starting,
    Recording,
    Working,
}

/// A program that is drawing pictures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    pub pid: u32,
    pub exe: String,
    pub name: String,
    pub fps: f32,
    pub mode: PresentMode,
    pub front: bool,
    pub score: i32,
}

/// What is known while recording.
#[derive(Clone, Debug, Default)]
pub struct Now {
    pub seconds: f64,
    /// 0 = until stopped.
    pub length: f64,
    pub frames: u64,
    pub slow: u32,
    pub marks: u32,
    pub recent: Vec<(f64, f32)>,
    pub second: Option<Second>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub phase: Phase,
    pub game: Option<Game>,
    pub programs: Vec<Game>,
    pub chosen: bool,
    pub now: Now,
    /// Why nothing can be measured at the moment.
    pub problem: Option<String>,
}

pub enum News {
    /// The game that was there is gone.
    Closed(String),
    Report(Box<(Recording, Report)>),
    /// The recording came to nothing.
    Nothing(String),
    Pressed(usize),
    Job(crate::jobs::Done),
}

pub struct Engine {
    asks: Option<Sender<Ask>>,
    pub state: Arc<Mutex<State>>,
}

static ENDING: AtomicBool = AtomicBool::new(false);

/// Ends the measurement at once and for good, when the app is about to be gone: after a crash, or
/// when Windows shuts down. The engine may still be running, but starts nothing any more.
pub fn abandon() {
    ENDING.store(true, SeqCst);
    stop_measuring(TRACE);
}

/// The engine's thread, for [`finish`].
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Waits until the measurement has ended. Without this Windows would go on measuring after the app
/// is gone. Only once the window is gone too: the engine talks to it until the very end.
pub fn finish() {
    let Some(t) = THREAD.lock().unwrap().take() else { return };
    let began = Instant::now();
    while !t.is_finished() && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !t.is_finished() {
        stop_measuring(TRACE);
    }
}

impl Engine {
    pub fn start(news: Sender<News>, wake: impl Fn() + Send + 'static) -> Engine {
        let (asks, rx) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let s = state.clone();
        let thread = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || Worker { rx, state: s, news, wake: Box::new(wake), ..Worker::empty() }.run())
            .expect("a thread");
        *THREAD.lock().unwrap() = Some(thread);
        Engine { asks: Some(asks), state }
    }
    pub fn ask(&self, a: Ask) {
        if let Some(t) = &self.asks {
            let _ = t.send(a);
        }
    }

    /// Tells the engine to end everything. See [`finish`].
    pub fn close(&mut self) {
        self.asks = None;
    }

    /// Does nothing by itself, for pictures of the window.
    #[cfg(debug_assertions)]
    pub fn asleep(state: State) -> Engine {
        Engine { asks: None, state: Arc::new(Mutex::new(state)) }
    }
}

struct Worker {
    rx: Receiver<Ask>,
    news: Sender<News>,
    wake: Box<dyn Fn() + Send>,
    state: Arc<Mutex<State>>,
    watcher: Option<Watcher>,
    recorder: Option<Recorder>,
    phase: Phase,
    chosen: Option<u32>,
    /// Since when the same program is in front while waiting for the game.
    front_since: Option<(u32, Instant)>,
    looked: Option<Instant>,
    /// The next try after the measurement could not be started.
    retry: Option<Instant>,
    known: HashMap<u32, (String, String)>,
    length: u32,
    sounds: bool,
    ping: bool,
    marks: u32,
    windows_dir: String,
}

impl Worker {
    fn empty() -> Worker {
        Worker {
            rx: channel().1,
            news: channel().0,
            wake: Box::new(|| {}),
            state: Default::default(),
            watcher: None,
            recorder: None,
            phase: Phase::Opening,
            chosen: None,
            front_since: None,
            looked: None,
            retry: None,
            known: HashMap::new(),
            length: 120,
            sounds: true,
            ping: true,
            marks: 0,
            windows_dir: prep::windows_dir(),
        }
    }

    fn run(mut self) {
        self.set(Phase::Watching);
        loop {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(a) => self.asked(a),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            match self.phase {
                Phase::Watching | Phase::Armed => self.watch(),
                Phase::Recording => self.record(),
                _ => {}
            }
        }
        if let Some(r) = self.recorder.take() {
            r.cancel();
        }
        if let Some(w) = self.watcher.take() {
            w.stop();
        }
    }

    fn set(&mut self, p: Phase) {
        self.phase = p;
        self.state.lock().unwrap().phase = p;
        (self.wake)();
    }

    fn sound(&self, s: Sound) {
        if self.sounds {
            play(s);
        }
    }

    fn asked(&mut self, a: Ask) {
        match (a, self.phase) {
            (Ask::Start, Phase::Watching) => {
                self.front_since = None;
                self.set(Phase::Armed);
            }
            (Ask::Toggle, Phase::Watching | Phase::Armed) => {
                let game = self.state.lock().unwrap().game.as_ref().map(|g| g.pid);
                // Pressed inside a game: that is the one, unless the player has said which one it is.
                let front = sensors::foreground().map(|f| f.pid);
                match self.chosen.or(front.filter(|p| self.could_be(*p))).or(game) {
                    Some(pid) => self.begin(pid),
                    None => {
                        // Pressed in this app's own window it is the same as the start button.
                        if front != Some(std::process::id()) {
                            self.sound(Sound::Problem);
                        }
                        self.set(Phase::Armed);
                    }
                }
            }
            (Ask::Toggle | Ask::Stop, Phase::Recording) => self.finish(),
            (Ask::Stop | Ask::Cancel, Phase::Armed) => self.set(Phase::Watching),
            (Ask::Cancel, Phase::Recording) => {
                self.sound(Sound::Stop);
                self.set(Phase::Working);
                if let Some(r) = self.recorder.take() {
                    r.cancel();
                }
                self.set(Phase::Watching);
            }
            (Ask::Mark, Phase::Recording) => {
                if let Some(r) = &mut self.recorder {
                    r.mark();
                    self.marks += 1;
                    self.sound(Sound::Mark);
                }
            }
            (Ask::Choose(p), _) => {
                self.chosen = p;
                self.looked = None;
            }
            (Ask::Options { length, sounds, ping }, _) => (self.length, self.sounds, self.ping) = (length, sounds, ping),
            _ => {}
        }
    }

    /// Is this program putting pictures on the screen, and may it be a game?
    fn could_be(&self, pid: u32) -> bool {
        self.state.lock().unwrap().programs.iter().any(|g| g.pid == pid && g.fps > 1.0 && g.score >= 0)
    }

    // ----- waiting for a game -----

    fn watch(&mut self) {
        if self.watcher.as_ref().is_some_and(|w| !w.is_running()) {
            self.watcher = None;
        }
        if self.watcher.is_none() {
            if self.retry.is_some_and(|t| t > Instant::now()) {
                return;
            }
            if ENDING.load(SeqCst) {
                return;
            }
            let r = Watcher::start(TRACE);
            if ENDING.load(SeqCst) {
                // It ended while this was starting.
                return stop_measuring(TRACE);
            }
            let mut s = self.state.lock().unwrap();
            match r {
                Ok(w) => {
                    self.watcher = Some(w);
                    s.problem = None;
                    self.retry = None;
                }
                Err(e) => {
                    s.problem = Some(e);
                    s.programs.clear();
                    s.game = None;
                    self.retry = Some(Instant::now() + Duration::from_secs(10));
                }
            }
            drop(s);
            (self.wake)();
            return;
        }
        if self.looked.is_some_and(|t| t.elapsed() < Duration::from_millis(450)) {
            return;
        }
        self.looked = Some(Instant::now());
        self.look();
        if self.phase != Phase::Armed {
            return;
        }
        // The game has to stay in front for a moment, or a quick glance at it would start things.
        let front = self.state.lock().unwrap().game.clone().filter(|g| g.front && g.fps > 0.5);
        match (front, self.front_since) {
            (Some(g), Some((pid, since))) if g.pid == pid => {
                if since.elapsed() > Duration::from_millis(1800) {
                    self.begin(pid);
                }
            }
            (Some(g), _) => self.front_since = Some((g.pid, Instant::now())),
            (None, _) => self.front_since = None,
        }
    }

    /// Finds out which programs draw pictures, and which of them is the game.
    fn look(&mut self) {
        let live = self.watcher.as_ref().unwrap().live.lock().unwrap().clone();
        let me = std::process::id();
        let front = sensors::foreground();
        let fresh = util::qpc_now() - 3 * util::qpc_freq();
        let screens: Vec<(i32, i32)> = front.iter().map(|f| (f.width, f.height)).collect();
        let mut list: Vec<Game> = Vec::new();
        for p in live.programs.iter().filter(|p| p.pid != me && p.last > fresh) {
            let (exe, path) = self
                .known
                .entry(p.pid)
                .or_insert_with(|| {
                    let path = nt::image_path(p.pid).unwrap_or_default();
                    (path.rsplit('\\').next().unwrap_or("").to_string(), path)
                })
                .clone();
            if exe.is_empty() {
                continue;
            }
            let mut score = looks_like_a_game(&exe, &path, &self.windows_dir);
            let in_front = front.as_ref().is_some_and(|f| f.pid == p.pid);
            if score >= 0 {
                score += if in_front { 20 } else { 0 };
                score += if p.mode.is_direct() { 25 } else { 0 };
                score += if p.fps > 20.0 { 5 } else { 0 };
                score += if in_front && screens.iter().any(|s| covers_a_screen(*s)) { 25 } else { 0 };
            }
            list.push(Game { pid: p.pid, name: self.title(p.pid, &exe), exe, fps: p.fps, mode: p.mode, front: in_front, score });
        }
        list.sort_by(|a, b| b.score.cmp(&a.score).then(b.fps.total_cmp(&a.fps)));
        // While waiting, whatever the player goes to is taken, as long as it could be a game.
        let enough = if self.phase == Phase::Armed { 20 } else { 45 };
        let mut game = match self.chosen {
            Some(p) => list.iter().find(|g| g.pid == p).cloned(),
            None => list.iter().find(|g| g.score >= enough).cloned(),
        };
        // A game that stands still or loads draws nothing for a while. It is still the game.
        if game.is_none()
            && let Some(b) = self.state.lock().unwrap().game.clone()
            && (self.chosen.is_none() || self.chosen == Some(b.pid))
            && nt::image_path(b.pid).is_some_and(|p| p.ends_with(&b.exe))
        {
            game = Some(Game { fps: 0.0, front: front.as_ref().is_some_and(|f| f.pid == b.pid), ..b });
        }
        if self.chosen.is_some() && game.is_none() {
            self.chosen = None;
        }
        self.known.retain(|pid, _| live.programs.iter().any(|p| p.pid == *pid));
        let mut s = self.state.lock().unwrap();
        // Another program can become the game while the first one still runs, so its process counts.
        if let Some(old) = s.game.as_ref().filter(|g| Some(g.pid) != game.as_ref().map(|n| n.pid))
            && !nt::image_path(old.pid).is_some_and(|p| p.ends_with(&old.exe))
        {
            let _ = self.news.send(News::Closed(old.name.clone()));
        }
        s.game = game;
        s.programs = list;
        s.chosen = self.chosen.is_some();
        s.problem = None;
        drop(s);
        (self.wake)();
    }

    fn title(&self, pid: u32, exe: &str) -> String {
        let title = windows::main_window(pid).map(|w| w.title).unwrap_or_default();
        fd_core::model::GameInfo { exe: exe.into(), title, ..Default::default() }.name()
    }

    // ----- recording -----

    fn begin(&mut self, pid: u32) {
        // Two statements on purpose: the lock of the first must be gone before the second.
        let g = self.state.lock().unwrap().programs.iter().find(|g| g.pid == pid).cloned();
        if g.is_some() {
            self.state.lock().unwrap().game = g;
        }
        self.set(Phase::Starting);
        if let Some(w) = self.watcher.take() {
            w.stop();
        }
        self.marks = 0;
        if ENDING.load(SeqCst) {
            return;
        }
        let r = Recorder::start(TRACE, pid, self.ping);
        if ENDING.load(SeqCst) {
            return stop_measuring(TRACE);
        }
        match r {
            Ok(r) => {
                self.recorder = Some(r);
                self.state.lock().unwrap().now = Now { length: self.length as f64, ..Default::default() };
                self.sound(Sound::Start);
                self.set(Phase::Recording);
            }
            Err(e) => {
                self.sound(Sound::Problem);
                let _ = self.news.send(News::Nothing(format!("The measurement could not be started: {e}")));
                self.set(Phase::Watching);
            }
        }
    }

    fn record(&mut self) {
        let Some(r) = &self.recorder else { return };
        let seconds = r.seconds();
        let gone = r.live.lock().unwrap().game_gone || !r.is_running();
        let full = seconds >= if self.length == 0 { LONGEST } else { self.length as f64 };
        if gone || full {
            return self.finish();
        }
        if self.looked.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.looked = Some(Instant::now());
        let live = r.live.lock().unwrap().clone();
        let latest = r.latest.lock().unwrap().clone();
        let mut s = self.state.lock().unwrap();
        s.now.seconds = seconds;
        s.now.frames = live.frames;
        s.now.slow = live.spikes;
        s.now.marks = self.marks;
        s.now.recent = live.recent.iter().copied().collect();
        s.now.second = latest;
        drop(s);
        (self.wake)();
    }

    fn finish(&mut self) {
        let Some(r) = self.recorder.take() else { return };
        let seconds = r.seconds();
        self.sound(Sound::Stop);
        self.set(Phase::Working);
        let news = if seconds < SHORTEST {
            r.cancel();
            News::Nothing("That was too short to measure anything. Let it run for at least ten seconds.".into())
        } else {
            match r.stop(&system::read()) {
                Ok(rec) if rec.frames.is_empty() => News::Nothing(format!("{} did not draw a single picture in that time.", rec.game.name())),
                Ok(rec) => {
                    let report = diagnose(&rec);
                    News::Report(Box::new((rec, report)))
                }
                Err(e) => News::Nothing(format!("The recording could not be finished: {e}")),
            }
        };
        let _ = self.news.send(news);
        self.set(Phase::Watching);
    }
}

fn covers_a_screen(size: (i32, i32)) -> bool {
    use std::sync::OnceLock;
    static SCREENS: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    let list = SCREENS.get_or_init(|| system::read().displays.iter().map(|d| (d.width, d.height)).collect());
    list.iter().any(|s| size.0 >= s.0 as i32 && size.1 >= s.1 as i32)
}
