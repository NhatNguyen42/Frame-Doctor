//! Runs a recording: joins the trace, the once-a-second readings and the player's marks.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fd_core::model::*;
use fd_core::programs::{self, ModuleRole};
use fd_core::stats::median;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

use crate::cardmeter::{CardMeter, Reading, busiest_card, card_use, widen};
use crate::etw::providers;
use crate::etw::session::{Trace, stop_by_name};
use crate::sensors::{Sensors, foreground};
use crate::track::{Live, Raw, Tracker};
use crate::util::{qpc_freq, qpc_now};
use crate::{names, nt, system, windows};

/// Watches all programs with as little effort as possible: who draws how many pictures.
pub struct Watcher {
    pub live: Arc<Mutex<Live>>,
    trace: Trace<Tracker>,
}

impl Watcher {
    pub fn start(name: &str) -> Result<Watcher, String> {
        let live = Arc::new(Mutex::new(Live::default()));
        let trace = Trace::start(&providers::light(name), Tracker::light(live.clone()))?;
        Ok(Watcher { live, trace })
    }
    pub fn is_running(&self) -> bool {
        self.trace.is_running()
    }
    pub fn stop(self) {
        let _ = self.trace.stop();
    }
}

/// Ends the measurement with this name, whoever started it. Windows keeps measuring until somebody
/// says stop, even when the app that asked for it is long gone.
pub fn stop_measuring(name: &str) {
    stop_by_name(name, Default::default());
}

/// What the once-a-second thread brings home.
#[derive(Default)]
struct Sensed {
    /// (number of the second, reading)
    samples: Vec<(i64, Second)>,
    /// Changes of the window in front: (time, is it the game?)
    focus: Vec<(i64, bool)>,
    card: Option<usize>,
    /// Who used the graphics cards, five times a second.
    used: Vec<Reading>,
    names: HashMap<u32, String>,
    /// Number of the game's card in those readings.
    card_key: Option<u64>,
    title: String,
    size: (i32, i32),
    screen: String,
}

pub struct Recorder {
    pub live: Arc<Mutex<Live>>,
    /// Latest reading of clocks, temperatures and so on.
    pub latest: Arc<Mutex<Option<Second>>>,
    trace: Trace<Tracker>,
    sensors: JoinHandle<Sensed>,
    halt: Arc<AtomicBool>,
    pid: u32,
    t0: i64,
    started: i64,
    marks: Vec<i64>,
    cpu0: f64,
}

/// Processor time this app has used so far, in seconds.
pub fn own_cpu_seconds() -> f64 {
    let mut t = [FILETIME::default(); 4];
    let [a, b, k, u] = &mut t;
    // SAFETY: asks about our own process.
    unsafe { GetProcessTimes(GetCurrentProcess(), a, b, k, u) };
    let s = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
    s(k) + s(u)
}

fn sense(pid: u32, ping: bool, start: Arc<AtomicI64>, halt: Arc<AtomicBool>, latest: Arc<Mutex<Option<Second>>>) -> Sensed {
    let mut out = Sensed::default();
    let mut s = Sensors::new(pid, ping);
    let mut meter = CardMeter::new();
    let freq = qpc_freq();
    let mut in_front = None;
    // The first reading only sets the starting point for rates.
    let mut next = 0i64;
    while !halt.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(40));
        let t0 = start.load(Relaxed);
        if t0 == 0 {
            continue;
        }
        if let Some(m) = meter.as_mut().filter(|m| m.age() >= 0.19) {
            out.used.push(m.read());
        }
        let now = qpc_now();
        let game = foreground().is_some_and(|f| f.pid == pid);
        if in_front != Some(game) {
            if in_front.is_some() {
                out.focus.push((now, game));
            }
            in_front = Some(game);
        }
        if now < t0 + next * freq {
            continue;
        }
        let second = (now - t0 + freq / 2) / freq;
        let v = s.sample();
        if next > 0 {
            *latest.lock().unwrap() = Some(v.clone());
            out.samples.push((second, v));
        }
        next = second + 1;
        if (second <= 2 || second % 10 == 0)
            && let Some(w) = windows::main_window(pid)
        {
            out.size = (w.width, w.height);
            out.screen = windows::screen_of(w.handle);
            if !w.title.is_empty() {
                out.title = w.title;
            }
        }
    }
    if let Some(m) = meter.as_mut().filter(|_| start.load(Relaxed) != 0) {
        // Windows books the last work a moment after it is done.
        std::thread::sleep(Duration::from_millis(120));
        out.used.push(m.read());
    }
    out.card = s.game_card;
    out.card_key = s.game_card.and_then(|i| s.cards.cards.get(i)).map(|c| c.key()).or_else(|| busiest_card(&out.used, pid));
    out.names = meter.map(|m| m.names).unwrap_or_default();
    out
}

impl Recorder {
    /// Starts measuring. Returns once data is flowing, which can take a few seconds on a busy PC.
    pub fn start(name: &str, pid: u32, ping: bool) -> Result<Recorder, String> {
        let live = Arc::new(Mutex::new(Live::default()));
        let latest = Arc::new(Mutex::new(None));
        let start = Arc::new(AtomicI64::new(0));
        let halt = Arc::new(AtomicBool::new(false));
        let sensors = {
            let (start, halt, latest) = (start.clone(), halt.clone(), latest.clone());
            std::thread::Builder::new().name("sensors".into()).spawn(move || sense(pid, ping, start, halt, latest)).map_err(|e| e.to_string())?
        };
        let trace = match Trace::start(&providers::full(name), Tracker::record(live.clone(), pid, start.clone())) {
            Ok(t) => t,
            Err(e) => {
                halt.store(true, Relaxed);
                return Err(e);
            }
        };
        // A little time for the picture to become complete: who runs where, which frames are open.
        let t0 = qpc_now() + qpc_freq() / 2;
        start.store(t0, Relaxed);
        let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        Ok(Recorder { live, latest, trace, sensors, halt, pid, t0, started, marks: Vec::new(), cpu0: own_cpu_seconds() })
    }

    /// Seconds recorded so far.
    pub fn seconds(&self) -> f64 {
        ((qpc_now() - self.t0) as f64 / qpc_freq() as f64).max(0.0)
    }

    /// The player felt something just now.
    pub fn mark(&mut self) {
        self.marks.push(qpc_now());
    }

    pub fn is_running(&self) -> bool {
        self.trace.is_running()
    }

    /// Throws the recording away.
    pub fn cancel(self) {
        self.halt.store(true, Relaxed);
        let _ = self.trace.stop();
        let _ = self.sensors.join();
    }

    /// Ends the recording and puts everything together. Takes a few seconds.
    pub fn stop(self, system: &SystemInfo) -> Result<Recording, String> {
        let end = qpc_now();
        let cpu = own_cpu_seconds() - self.cpu0;
        self.halt.store(true, Relaxed);
        let lost = self.trace.lost();
        let raw = self.trace.stop()?.finish(end);
        let sensed = self.sensors.join().map_err(|_| "the sensor thread failed".to_string())?;
        let mut r = join(self.pid, raw, sensed, system);
        r.started = self.started;
        r.names = names::look_up(r.programs());
        r.lost = lost;
        r.own_cpu = (cpu / r.seconds.max(0.1) / system.threads.max(1) as f64 * 100.0) as f32;
        let t0 = self.t0;
        r.marks = self.marks.iter().map(|m| (*m - t0) as f64 / qpc_freq() as f64).filter(|t| *t > 0.0).collect();
        Ok(r)
    }
}

/// How many frames fall into a stretch of time, the ones at its ends in part.
fn frames_between(frames: &[Frame], lo: f64, hi: f64) -> f32 {
    let from = frames.partition_point(|f| f.t <= lo);
    let start = |f: &Frame| f.t - (f.ms as f64 / 1000.0).max(1e-6);
    frames[from..].iter().take_while(|f| start(f) < hi).map(|f| ((f.t.min(hi) - start(f).max(lo)) / (f.t - start(f))) as f32).sum()
}

/// The same for a stretch that may reach beyond the end of the recording. The game went on after
/// that, at the pace of its last seconds.
fn frames_until(frames: &[Frame], lo: f64, hi: f64, end: f64) -> f32 {
    let last = end.min(3.0);
    let pace = if last > 0.0 { frames_between(frames, end - last, end) as f64 / last } else { 0.0 };
    frames_between(frames, lo, hi) + (pace * (hi - end.max(lo)).max(0.0)) as f32
}

fn join(pid: u32, raw: Raw, sensed: Sensed, system: &SystemInfo) -> Recording {
    let freq = qpc_freq() as f64;
    let sec = |t: i64| (t - raw.t0) as f64 / freq;
    let seconds = sec(raw.end).max(0.0);
    let mut r = Recording { format: FORMAT, app: env!("CARGO_PKG_VERSION").into(), seconds, system: system.clone(), ..Default::default() };

    r.frames = raw.frames;
    let frames = &r.frames;
    let used = |lo: i64, hi: i64| {
        let mut u = card_use(&sensed.used, lo, hi, sensed.card_key?, pid, &sensed.names)?;
        u.frames = frames_until(frames, sec(lo), sec(hi), seconds);
        Some(u)
    };

    // Each second of the trace gets the reading taken at its end.
    let mut spill = raw.spill.iter().peekable();
    let mut spilled = 0.0;
    for (hi, b) in raw.seconds {
        let t = sec(hi);
        let n = t.round() as i64;
        let near = sensed.samples.iter().min_by_key(|s| (s.0 - n).abs()).filter(|s| (s.0 - n).abs() <= 3);
        let mut s = near.map(|s| s.1.clone()).unwrap_or(Second { cpu_limit: 100.0, ping_router_ms: -2.0, ping_net_ms: -2.0, ..Default::default() });
        while spill.peek().is_some_and(|x| x.0 <= t) {
            spilled = spill.next().unwrap().1;
        }
        s.vram_spill_mb = spilled;
        s.card = used(hi - qpc_freq(), hi);
        s.t = t;
        s.b = b;
        r.timeline.push(s);
    }

    r.spikes = raw.spikes;
    r.normal = raw.normal;
    r.total = raw.total;
    let focus: Vec<(f64, bool)> = sensed.focus.iter().map(|(t, on)| (sec(*t), *on)).filter(|f| f.0 > 0.0 && f.0 <= seconds).collect();
    for s in &mut r.spikes {
        let from = s.t - s.ms as f64 / 1000.0;
        let tick = |t: f64| raw.t0 + (t * freq) as i64;
        let (lo, hi) = widen(&sensed.used, tick(from), tick(s.t + 0.05));
        s.card = used(lo, hi);
        s.focus_change = focus.iter().any(|f| f.0 > from - 0.4 && f.0 < s.t + 0.6);
        let i = r.frames.partition_point(|f| f.t < s.t - 1e-7);
        let mode = |i: Option<usize>| i.and_then(|i| r.frames.get(i)).map_or(PresentMode::Unknown, |f| f.mode);
        let (a, b) = (mode(i.checked_sub(3)), mode(Some(i + 3)));
        s.mode_change = a != PresentMode::Unknown && b != PresentMode::Unknown && a.is_direct() != b.is_direct();
    }

    for (t, name) in raw.started {
        r.events.push(Event { t, kind: EventKind::ProgramStarted, text: name });
    }
    for (t, name) in raw.ended {
        r.events.push(Event { t, kind: EventKind::ProgramClosed, text: name });
    }
    for (t, on) in focus {
        r.events.push(Event { t, kind: if on { EventKind::FocusGained } else { EventKind::FocusLost }, text: String::new() });
    }
    r.events.sort_by(|a, b| a.t.total_cmp(&b.t));
    r.events.truncate(2000);

    r.net = network(&raw.udp_in, raw.bytes_in, raw.bytes_out, seconds);

    let mut loaded: Vec<String> = raw
        .modules
        .iter()
        .filter(|m| {
            matches!(
                programs::module(&m.name),
                Some(ModuleRole::Overlay(_) | ModuleRole::Limiter(_) | ModuleRole::FrameGeneration | ModuleRole::Upscaler(_) | ModuleRole::AntiCheat(_))
            )
        })
        .map(|m| m.name.to_ascii_lowercase())
        .collect();
    loaded.sort();
    loaded.dedup();
    r.loaded = loaded;

    let running = nt::processes(false);
    let path = nt::image_path(pid).or_else(|| raw.modules.iter().find(|m| m.name.ends_with(".exe")).map(|m| nt::nt_to_dos(&m.path))).unwrap_or_default();
    let exe = path.rsplit('\\').next().unwrap_or("").to_string();
    let drive = if path.is_empty() { String::new() } else { system::drive_of(&path) };
    let names = raw.modules.iter().map(|m| m.name.to_string());
    r.game = GameInfo {
        anti_cheat: protection(&path, names, running.iter().map(|p| p.name.clone()), raw.drivers.iter().cloned()),
        on_hdd: system::is_hdd(&drive).unwrap_or(false),
        width: if raw.size.0 > 0 { raw.size.0 } else { sensed.size.0.max(0) as u32 },
        height: if raw.size.1 > 0 { raw.size.1 } else { sensed.size.1.max(0) as u32 },
        display: system.displays.iter().position(|d| d.id == sensed.screen),
        title: sensed.title,
        gpu: sensed.card,
        api: raw.api,
        exe,
        path,
        pid,
        drive,
    };
    r.ram_users = ram_users(&running);
    r
}

/// Programs by how much RAM they hold, all their processes together.
pub fn ram_users(running: &[nt::ProcessInfo]) -> Vec<Share> {
    let mut v: Vec<Share> = Vec::new();
    for p in running.iter().filter(|p| p.pid != 0) {
        let mb = p.private_working_set as f32 / 1_048_576.0;
        match v.iter_mut().find(|s| s.name.eq_ignore_ascii_case(&p.name)) {
            Some(s) => s.ms += mb,
            None => v.push(Share { name: p.name.clone(), ms: mb }),
        }
    }
    v.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    v.truncate(12);
    v
}

/// The anti-cheat this game runs with, as far as it shows from outside.
pub fn protection(path: &str, modules: impl Iterator<Item = String>, processes: impl Iterator<Item = String>, drivers: impl Iterator<Item = String>) -> String {
    if let Some(n) = modules.filter_map(|m| programs::anti_cheat(&m)).next() {
        return n.into();
    }
    // Some protections run all the time, also with games that have nothing to do with them.
    let p = path.to_ascii_lowercase();
    let mut seen = processes.chain(drivers).filter_map(|n| programs::anti_cheat(&n)).filter(|n| match *n {
        "Riot Vanguard" => p.contains("riot games"),
        "FACEIT Anti-Cheat" => false,
        "HoYoverse protection" => ["genshin", "star rail", "zenless", "honkai", "hoyo", "mihoyo"].iter().any(|g| p.contains(g)),
        _ => true,
    });
    seen.next().unwrap_or("").into()
}

/// How evenly data came from the game's server. Only the fast one-way kind (UDP) says something
/// about that; games use it for everything that has to be quick.
fn network(udp: &[f64], bytes_in: u64, bytes_out: u64, seconds: f64) -> NetInfo {
    let s = seconds.max(0.1);
    let kbit = |b: u64| (b as f64 * 8.0 / 1000.0 / s) as f32;
    let mut n = NetInfo { packets_per_s: (udp.len() as f64 / s) as f32, kbit_in: kbit(bytes_in), kbit_out: kbit(bytes_out), ..Default::default() };
    if udp.len() < 20 {
        return n;
    }
    let gaps: Vec<f32> = udp.windows(2).map(|w| ((w[1] - w[0]) * 1000.0) as f32).collect();
    n.normal_gap_ms = median(&gaps);
    // A game that sends little has long gaps by nature; those say nothing.
    if n.packets_per_s > 4.0 {
        let limit = (n.normal_gap_ms * 6.0).max(150.0);
        n.gaps = gaps.iter().zip(&udp[1..]).filter(|(g, _)| **g > limit).map(|(g, t)| NetGap { t: *t, ms: *g }).take(200).collect();
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_frames_in_a_stretch() {
        let frames: Vec<Frame> = (1..=100).map(|i| Frame { t: i as f64 * 0.01, ms: 10.0, ..Default::default() }).collect();
        assert!((frames_between(&frames, 0.2, 0.4) - 20.0).abs() < 0.01);
        assert!((frames_between(&frames, 0.205, 0.41) - 20.5).abs() < 0.01);
        assert!((frames_between(&frames, 0.301, 0.304) - 0.3).abs() < 0.01);
        assert_eq!(frames_between(&frames, 2.0, 3.0), 0.0);
        assert_eq!(frames_between(&[], 0.0, 1.0), 0.0);
        // The recording ends after one second, the reading of the card a little later.
        assert!((frames_until(&frames, 0.9, 1.15, 1.0) - 25.0).abs() < 0.01);
        assert!((frames_until(&frames, 0.2, 0.4, 1.0) - 20.0).abs() < 0.01);
    }

    #[test]
    fn network_gaps() {
        let mut udp: Vec<f64> = (0..600).map(|i| i as f64 / 60.0).collect();
        udp.retain(|t| !(4.0..4.5).contains(t));
        let n = network(&udp, 1_000_000, 0, 10.0);
        assert_eq!(n.gaps.len(), 1);
        assert!((n.gaps[0].ms - 517.0).abs() < 5.0 && (n.gaps[0].t - 4.5).abs() < 0.01, "{:?}", n.gaps);
        assert!((n.kbit_in - 800.0).abs() < 1.0);
        assert!(network(&[1.0, 5.0, 9.0], 0, 0, 10.0).gaps.is_empty());
    }

    #[test]
    fn protection_belongs_to_the_game() {
        let none = || std::iter::empty::<String>();
        let drivers = || ["vgk.sys".to_string(), "nvlddmkm.sys".into()].into_iter();
        assert_eq!(protection(r"C:\Riot Games\League of Legends\Game\League of Legends.exe", none(), none(), drivers()), "Riot Vanguard");
        assert_eq!(protection(r"D:\Steam\other.exe", none(), none(), drivers()), "");
        assert_eq!(protection(r"D:\Steam\other.exe", none(), ["EasyAntiCheat_EOS.exe".to_string()].into_iter(), none()), "Easy Anti-Cheat");
    }
}
