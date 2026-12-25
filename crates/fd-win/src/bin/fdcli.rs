//! Developer tool: runs the measuring parts without the window.

use std::collections::BTreeMap;
use std::time::Duration;

use fd_win::etw::schema::Ev;
use fd_win::etw::session::*;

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
        _ => println!("usage: fdcli count [seconds] [light|full|nokernel]"),
    }
}
