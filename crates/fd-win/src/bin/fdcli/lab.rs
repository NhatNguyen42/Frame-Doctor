//! Accuracy test: starts the test game with one problem made on purpose, records it like any other
//! game, and checks that the report names that problem.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use fd_core::report::{Finding, Report, Severity, diagnose};

struct Scene {
    name: &'static str,
    game: &'static str,
    /// Another program that runs next to the game: (file name, arguments).
    guest: Option<(&'static str, &'static str)>,
    /// Any of these findings is a right answer.
    expect: &'static [&'static str],
    /// Words that have to be in the title or the evidence.
    title: &'static str,
}

const SCENES: &[Scene] = &[
    Scene { name: "gpu", game: "gpu", guest: None, expect: &["limit-gpu"], title: "graphics card" },
    Scene { name: "gpu12", game: "gpu --dx12", guest: None, expect: &["limit-gpu"], title: "graphics card" },
    Scene { name: "cpu", game: "cpu", guest: None, expect: &["limit-cpu"], title: "processor" },
    Scene { name: "cpu-all", game: "cpu-all", guest: None, expect: &["limit-cpuall", "limit-background"], title: "" },
    Scene { name: "cap", game: "cap", guest: None, expect: &["limit-cap"], title: "100 FPS" },
    Scene { name: "vsync", game: "vsync", guest: None, expect: &["limit-cap"], title: "screen" },
    Scene { name: "spike-cpu", game: "spike-cpu --every 1.3", guest: None, expect: &["stutter-game"], title: "" },
    Scene { name: "spike-gpu", game: "spike-gpu --every 1.3", guest: None, expect: &["stutter-gpu"], title: "" },
    Scene { name: "spike-disk", game: "spike-disk --every 1.3", guest: None, expect: &["stutter-loading"], title: "" },
    Scene { name: "spike-page", game: "spike-page --every 1.3", guest: None, expect: &["stutter-loading", "memory"], title: "" },
    Scene { name: "spike-shader", game: "spike-shader --every 1.3", guest: None, expect: &["stutter-shaders"], title: "" },
    Scene { name: "spike-wait", game: "spike-wait --every 1.3", guest: None, expect: &["stutter-pause"], title: "" },
    Scene {
        name: "hog",
        game: "cpu --low",
        guest: Some(("fd-hog.exe", "hog")),
        expect: &["limit-background", "stutter-background"],
        title: "",
    },
    Scene {
        name: "hog-spike",
        game: "cap --low",
        guest: Some(("fd-hog.exe", "hog-spike --every 1.3")),
        expect: &["stutter-background"],
        title: "fd-hog",
    },
    Scene {
        name: "gpu-guest",
        game: "gpu",
        // Beside the game: a window that is covered gets no new pictures from Windows.
        guest: Some(("fd-guest.exe", "gpu --at 1330")),
        expect: &["gpu-shared", "stutter-gpu-program"],
        title: "fd-guest",
    },
    // The guest is there all the time, but the hitches are the game's own.
    Scene {
        name: "heavy-beside-guest",
        game: "spike-gpu --every 1.3",
        guest: Some(("fd-guest.exe", "cap --at 1330 --fps 60 --gpu 8000")),
        expect: &["stutter-gpu"],
        title: "",
    },
    // The other way round: the game is always the same, and the guest has the hitches.
    Scene {
        name: "gpu-guest-spike",
        game: "cap --gpu 8000",
        guest: Some(("fd-guest.exe", "spike-gpu --at 1330 --every 1.3")),
        expect: &["stutter-gpu-program"],
        title: "fd-guest",
    },
];

/// Ends the program when the scene is over, whatever happens in between.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(exe: &std::path::Path, args: &str, seconds: f64) -> (Running, u32) {
    let mut c = Command::new(exe)
        .args(args.split_whitespace())
        .args(["--seconds", &seconds.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("fd-lab.exe has to lie next to fdcli.exe");
    let pid = c.id();
    let out = c.stdout.take().unwrap();
    // Keep reading, or the program would stop once the pipe is full.
    std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(drop));
    (Running(c), pid)
}

fn judge(s: &Scene, r: &Report) -> bool {
    let hit = r.findings.iter().find(|f| s.expect.contains(&f.id.as_str()));
    // The planted problem must also be the loudest one of its kind,
    let first = r.findings.iter().find(|f| f.id.split('-').next() == hit.and_then(|h| h.id.split('-').next()));
    // and the one that the report opens with, if anything is worth opening with.
    let opens = r.findings.iter().find(|f| f.severity >= Severity::Medium).is_none_or(|f| s.expect.contains(&f.id.as_str()));
    // With real programs on the same card or processor, the planted one is one name among several.
    let named = |h: &Finding| h.title.contains(s.title) || h.evidence.iter().any(|e| e.contains(s.title));
    opens && hit.is_some_and(|h| named(h) && first.is_some_and(|f| f.id == h.id))
}

/// "Without it the game could reach about 120 FPS": the same game with and without another program
/// on the graphics card, and with and without a frame limit. Its load is fixed here, not chosen to
/// fit the card.
pub fn promise(only: Option<&str>) {
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let (lab, guest) = (dir.join("fd-lab.exe"), dir.join("fd-guest.exe"));
    std::fs::copy(&lab, &guest).unwrap();
    let system = fd_win::system::read();
    let save = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recordings/promise");
    std::fs::create_dir_all(&save).unwrap();
    let record = |args: &str, other: Option<&str>| {
        let other = other.map(|a| start(&guest, a, 12.0));
        let (game, pid) = start(&lab, args, 12.0);
        std::thread::sleep(Duration::from_millis(1800));
        let rec = fd_win::recorder::Recorder::start("FrameDoctorLab", pid, false).expect("start");
        while rec.seconds() < 5.0 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let r = rec.stop(&system).expect("stop");
        drop((game, other));
        std::fs::write(save.join(format!("{}.json", args.replace(' ', ""))), serde_json::to_string(&r).unwrap()).unwrap();
        r
    };
    let limits = [("cap --gpu 6000", "gpu --gpu 6000"), ("cap --gpu 12000", "gpu --gpu 12000"), ("cap --cpu 8", "cpu --cpu 8"), ("cap --fps 60 --cpu 11", "cpu --cpu 11")];
    for (held, free) in limits.iter().filter(|_| only != Some("guest")) {
        let (a, b) = (diagnose(&record(held, None)), diagnose(&record(free, None)));
        let l = &a.limits;
        println!("{held}: {:.0} FPS, the card could reach {:.0}, the processor {:.0}. Without the limit {:.0} FPS", a.stats.fps, l.gpu_fps, l.cpu_fps, b.stats.fps);
    }
    let guests = [
        ("gpu --gpu 16000", "gpu --at 1330 --gpu 16000"),
        ("gpu --gpu 8000", "cap --at 1330 --fps 60 --gpu 16000"),
        ("gpu --gpu 20000", "cap --at 1330 --fps 60 --gpu 8000"),
    ];
    for (game, other) in guests.into_iter().filter(|_| only != Some("limit")) {
        let (shared, alone) = (record(game, Some(other)), record(game, None));
        let (a, b) = (diagnose(&shared), diagnose(&alone));
        let text = a.findings.iter().find(|f| f.id == "gpu-shared").map_or("nobody else on the card", |f| &f.text);
        println!("{game} beside {other}: {:.0} FPS, alone {:.0} FPS", a.stats.fps, b.stats.fps);
        println!("      {text}");
        for (name, r) in [("shared", &shared), ("alone", &alone)] {
            let own: Vec<String> = r.timeline.iter().filter_map(|s| s.card.as_ref()).map(|c| format!("{:.0}%/{:.1} ms", 100.0 * c.game_ms / c.len_ms.max(1.0), c.game_ms / c.frames.max(1.0))).collect();
            println!("      {name}: own share/per picture {}", own.join(" "));
        }
    }
}

pub fn run(args: &[String]) {
    let seconds: f64 = args.iter().position(|a| a == "--seconds").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(6.0);
    let wanted: Vec<&String> = args.iter().filter(|a| SCENES.iter().any(|s| s.name == a.as_str())).collect();
    let extra = if args.iter().any(|a| a == "--full") { " --full" } else { "" };
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let lab = dir.join("fd-lab.exe");
    let save = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recordings/lab");
    std::fs::create_dir_all(&save).unwrap();
    let system = fd_win::system::read();
    let (mut good, mut n) = (0, 0);
    for s in SCENES.iter().filter(|s| wanted.is_empty() || wanted.iter().any(|w| w.as_str() == s.name)) {
        n += 1;
        let guest = s.guest.map(|(name, args)| {
            let exe = dir.join(name);
            std::fs::copy(&lab, &exe).unwrap();
            start(&exe, args, seconds + 8.0)
        });
        let (game, pid) = start(&lab, &format!("{}{extra}", s.game), seconds + 6.0);
        // Loading and finding the right load are not part of the scene.
        std::thread::sleep(Duration::from_millis(1800));
        let rec = fd_win::recorder::Recorder::start("FrameDoctorLab", pid, false).expect("start");
        while rec.seconds() < seconds {
            std::thread::sleep(Duration::from_millis(50));
        }
        let r = rec.stop(&system).expect("stop");
        drop((game, guest));
        let report = diagnose(&r);
        std::fs::write(save.join(format!("{}.json", s.name)), serde_json::to_string(&r).unwrap()).unwrap();
        let ok = judge(s, &report);
        good += ok as u32;
        println!("{} {}: {}", if ok { "RIGHT" } else { "WRONG" }, s.name, report.headline);
        println!("      {:.0} FPS, 1% low {:.0}, {} frames, {} spikes", report.stats.fps, report.stats.low1, r.frames.len(), r.spikes.len());
        for f in report.findings.iter().filter(|f| f.severity > Severity::Good || f.id.starts_with("limit")) {
            println!("      {:?} {} | {}", f.severity, f.id, f.title);
            if s.expect.contains(&f.id.as_str()) {
                f.evidence.iter().for_each(|e| println!("        - {e}"));
            }
        }
    }
    println!("{good} of {n} right");
}
