//! Developer tool: runs the measuring parts without the window.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
            let tr = Trace::start(&providers::full("FrameDoctorDev"), Tracker::record(live.clone(), pid, t0)).expect("start");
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
        _ => println!("usage: fdcli count [seconds] [light|full|nokernel]"),
    }
}
