//! Developer tool: runs the measuring parts without the window.

mod lab;
mod preptest;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fd_core::model::Recording;
use fd_win::etw::providers;
use fd_win::etw::schema::Ev;
use fd_win::etw::session::*;
use fd_win::track::{Live, Tracker};
use fd_win::{nt, util};

#[derive(Default)]
struct Count(BTreeMap<(u32, u16, u8, u8), (u64, u64, usize)>, BTreeMap<(u32, u16, u8, u8), String>);
impl Sink for Count {
    fn event(&mut self, ev: &Ev) {
        let k = (ev.rec.EventHeader.ProviderId.data1, ev.id(), ev.opcode(), ev.version());
        self.1.entry(k).or_insert_with(|| {
            let hex: String = ev.data.iter().take(260).map(|b| format!("{b:02x}")).collect();
            format!("{}\n      pid={} tid={} cpu={} flags={:x} data={hex}", fd_win::etw::schema::describe(ev), ev.pid() as i32, ev.tid() as i32, ev.cpu(), ev.rec.EventHeader.Flags)
        });
        let e = self.0.entry(k).or_default();
        e.0 += 1;
        e.1 += ev.data.len() as u64;
        e.2 = e.2.max(ev.data.len());
    }
}

fn show(r: &Recording) {
    let d = fd_core::report::diagnose(r);
    println!("{} ({}, {}, card {:?}, protection {:?}), {:.1} s, {} frames, lost {}, own {:.2}%", r.game.exe, r.game.api, r.game.title, r.game.gpu, r.game.anti_cheat, r.seconds, r.frames.len(), r.lost, r.own_cpu);
    println!("== {:?}: {}\n{}", d.severity, d.headline, d.summary);
    for f in &d.findings {
        println!("\n[{:?}/{:?} {} {:.1}] {}\n  {}", f.severity, f.area, f.id, f.weight, f.title, f.text);
        f.evidence.iter().for_each(|e| println!("  - {e}"));
        f.fixes.iter().for_each(|x| println!("  > {}{}", x.text, x.action.as_ref().map_or(String::new(), |a| format!("  [{a:?}]"))));
    }
    d.notes.iter().for_each(|n| println!("note: {n}"));
    println!("\nstutters:");
    for s in d.stutters.iter().take(20) {
        println!("  {:6.2} s  {:6.1} ms (normal {:.1}, extra {:.1})  {:?}", s.t, s.worst_ms, s.normal_ms, s.extra_ms, s.causes);
    }
    println!("limits: {:?} cap {:?} gpu {:.0} cpu {:.0}", d.limits.shares, d.limits.cap, d.limits.gpu_fps, d.limits.cpu_fps);
    println!("stats: {:?}", d.stats);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("count") => {
            let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
            let mut cfg = match args.get(2).map(String::as_str) {
                Some("light") => fd_win::etw::providers::light("FrameDoctorDev"),
                _ => fd_win::etw::providers::full("FrameDoctorDev"),
            };
            if args.get(2).is_some_and(|a| a == "nokernel") {
                cfg.kernel_flags = 0;
            }
            let t0 = std::time::Instant::now();
            let tr = Trace::start(&cfg, Count::default()).expect("start");
            println!("started in {:?}", t0.elapsed());
            std::thread::sleep(Duration::from_secs(secs));
            let lost = tr.lost();
            let t1 = std::time::Instant::now();
            let c = tr.stop().expect("stop");
            println!("stopped in {:?}, lost {lost}", t1.elapsed());
            for ((p, id, op, v), (n, b, m)) in &c.0 {
                println!("{p:08x} id={id} op={op} v={v}: {n} events, avg {} bytes, max {m}", b / n);
                println!("      {}", c.1[&(*p, *id, *op, *v)]);
            }
        }
        Some("fps") => {
            let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
            let live = Arc::new(Mutex::new(Live::default()));
            let tr = Trace::start(&providers::light("FrameDoctorDev"), Tracker::light(live.clone())).expect("start");
            for _ in 0..secs {
                std::thread::sleep(Duration::from_secs(1));
                let l = live.lock().unwrap();
                println!("behind by {:.2} s", (util::qpc_now() - l.now) as f64 / util::qpc_freq() as f64);
                for p in &l.programs {
                    println!("  {:>6} {:<30} {:7.1} fps  {:?} {:?}", p.pid, nt::image_path(p.pid).unwrap_or_default().rsplit('\\').next().unwrap(), p.fps, p.mode, p.runtime);
                }
            }
            println!("lost {}", tr.lost());
        }
        Some("record") => {
            let pid: u32 = args.get(1).and_then(|s| s.parse().ok()).expect("process id");
            let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5);
            let live = Arc::new(Mutex::new(Live::default()));
            let t0 = util::qpc_now();
            let start = Arc::new(AtomicI64::new(0));
            let tr = Trace::start(&providers::full("FrameDoctorDev"), Tracker::record(live.clone(), pid, start.clone())).expect("start");
            start.store(util::qpc_now() + util::qpc_freq() / 2, Relaxed);
            let ready = Duration::from_secs_f64((util::qpc_now() - t0) as f64 / util::qpc_freq() as f64);
            std::thread::sleep(Duration::from_secs(secs));
            let (lost, events) = (tr.lost(), tr.events());
            let t1 = std::time::Instant::now();
            let end = util::qpc_now();
            let tracker = tr.stop().expect("stop");
            let stopped = t1.elapsed();
            let raw = tracker.finish(end);
            println!("{events} events, lost {lost}, started in {ready:?}, stopped in {stopped:?}, finished in {:?}", t1.elapsed());
            println!("api {}, {} frames, {} seconds, {} spikes, {} normal samples, size {:?}", raw.api, raw.frames.len(), raw.seconds.len(), raw.spikes.len(), raw.normal.len(), raw.size);
            if let Some(path) = args.get(3) {
                let mut s = String::from("qpc,ms,present,gpu,shown,latency,mode,sync,tearing,dropped\n");
                for f in &raw.frames {
                    let q = raw.t0 + (f.t * util::qpc_freq() as f64).round() as i64;
                    s += &format!("{q},{},{},{},{},{},{:?},{},{},{}\n", f.ms, f.present_ms, f.gpu_ms, f.shown_ms, f.latency_ms, f.mode, f.sync, f.tearing, f.dropped);
                }
                std::fs::write(path, s).unwrap();
            }
            for (_, b) in &raw.seconds {
                println!("len {:.0} gpu {:.0} (+{:.0}) cpu {:.0} top {:.0} game {:.0} others {:.0} starved {:.1} paging {:.1} disk {:.1}/{:.1} shader {:.1} drv {:.1} idle {:.0}", b.len_ms, b.gpu_ms, b.gpu_other_ms, b.cpu_ms, b.top_thread_ms, b.game_cpu_ms, b.other_cpu_ms, b.starved_ms, b.paging_ms, b.disk_wait_ms, b.disk_ms, b.shader_ms, b.driver_ms, b.idle_ms);
            }
            for (_, b) in &raw.seconds {
                let t = &b.trail;
                println!("trail {:.0}: run {:.0} starved {:.1} gpu {:.0} (+{:.0}) disk {:.1} paging {:.1} pause {:.0} other {:.1} ? {:.1}", t.len_ms, t.run_ms, t.starved_ms, t.gpu_ms, t.gpu_other_ms, t.disk_ms, t.paging_ms, t.pause_ms, t.other_ms, t.unknown_ms);
            }
            println!("{}", serde_json::to_string_pretty(&raw.total).unwrap());
            for s in raw.spikes.iter().take(5) {
                println!("{}", serde_json::to_string(s).unwrap());
            }
        }
        // What the preparation page would show. Changes nothing.
        Some("prep") => {
            let w = fd_win::prep::windows_dir();
            for r in fd_win::prep::candidates(&[]) {
                println!("{:5} {:<34} {:<52} {} processes, windows {:?}", format!("{:?}", r.advice(&w)), r.name(), r.uses(), r.pids.len(), r.windows);
            }
        }
        Some("preptest") => preptest::run(),
        Some("sense") => {
            let pid: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            let t = std::time::Instant::now();
            let mut s = fd_win::sensors::Sensors::new(pid, true);
            println!("ready in {:?}", t.elapsed());
            for c in &s.cards.cards {
                println!("{} {:?}", c.counter_name(), c.info);
            }
            for _ in 0..args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3) {
                std::thread::sleep(Duration::from_secs(1));
                let t = std::time::Instant::now();
                let v = s.sample();
                println!("took {:?}: {v:?} card {:?}", t.elapsed(), s.game_card);
            }
            println!("{:?}", fd_win::sensors::foreground());
        }
        // A whole diagnosis: `play <pid> [seconds] [file to save the recording to]`.
        Some("play") => {
            let pid: u32 = args.get(1).and_then(|s| s.parse().ok()).expect("process id");
            let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(20);
            let system = fd_win::system::read();
            let t = std::time::Instant::now();
            let rec = fd_win::recorder::Recorder::start("FrameDoctorDev", pid, true).expect("start");
            let ready = t.elapsed();
            let begin = util::qpc_now();
            while rec.seconds() < secs as f64 && !rec.live.lock().unwrap().game_gone {
                std::thread::sleep(Duration::from_millis(100));
            }
            let t = std::time::Instant::now();
            let r = rec.stop(&system).expect("stop");
            println!("ready in {ready:?}, stopped in {:?}, began at {begin}", t.elapsed());
            if let Some(path) = args.get(3) {
                std::fs::write(path, serde_json::to_string(&r).unwrap()).unwrap();
            }
            show(&r);
        }
        // Checks the answers against problems made on purpose.
        Some("lab") => lab::run(&args[1..]),
        Some("promise") => lab::promise(args.get(1).map(String::as_str)),
        // The same for a saved recording.
        Some("read") => {
            let r: Recording = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
            show(&r);
        }
        Some("checkup") => {
            let system = fd_win::system::read();
            let t = std::time::Instant::now();
            let f = fd_win::facts::read(&system);
            println!("read in {:?}", t.elapsed());
            println!("{:?}\ngame mode {} recording {} scheduling {:?} integrity {:?} pagefile {:.0} avail {:.0} up {:.1} h restart {} clock {} wifi {:?} load {:.0}", f.power, f.game_mode, f.background_recording, f.gpu_scheduling, f.memory_integrity, f.pagefile_mb, f.ram_avail_mb, f.uptime_hours, f.restart_waiting, f.clock_hz, f.wifi, f.cpu_load);
            println!("{:?}\n{:?}", f.drives, f.disks);
            f.log.iter().for_each(|l| println!("log: {l:?}"));
            f.startup.iter().for_each(|s| println!("start: {s:?}"));
            f.busy.iter().take(12).for_each(|s| println!("busy: {s:?}"));
            for c in fd_core::checkup::judge(&f, &fd_win::util::local_time) {
                println!("\n[{:?}/{:?} {}] {}\n  {}", c.status, c.group, c.id, c.title, c.text);
                std::iter::once(&c.times.head).chain(&c.times.rows).filter(|r| !r.is_empty()).for_each(|r| println!("  | {}", r.join(" | ")));
                c.fixes.iter().for_each(|x| println!("  > {}{}", x.text, x.action.as_ref().map_or(String::new(), |a| format!("  [{a:?}]"))));
            }
        }
        Some("system") => {
            let t = std::time::Instant::now();
            let s = fd_win::system::read();
            println!("{s:#?}\nread in {:?}", t.elapsed());
            for x in fd_win::smbios::read().sticks {
                println!("{x:?}");
            }
            for d in ["A:\\", "C:\\"] {
                println!("{d} hard disk: {:?}", fd_win::system::is_hdd(d));
            }
        }
        _ => println!("usage: fdcli count [seconds] [light|full|nokernel]"),
    }
}
