//! Tries the preparation functions out on programs made for this. Nothing else on the PC is closed
//! or changed: the power plan is only "changed" to the one that is active anyway.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use fd_core::prep::Running;
use fd_win::{nt, power, prep};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

fn pids(name: &str) -> Vec<u32> {
    nt::processes(false).into_iter().filter(|p| p.name.eq_ignore_ascii_case(name)).map(|p| p.pid).collect()
}

fn priority(pid: u32) -> u32 {
    // SAFETY: looks at one number of our own test program.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let p = GetPriorityClass(h);
        CloseHandle(h);
        p
    }
}

struct Test {
    dir: PathBuf,
    lab: PathBuf,
    good: u32,
    bad: u32,
}

impl Test {
    fn start(&self, kind: &str) -> (String, Child) {
        let name = format!("fd-dummy-{kind}.exe");
        let exe = self.dir.join(&name);
        std::fs::copy(&self.lab, &exe).unwrap();
        (name, Command::new(&exe).args(["dummy", kind]).spawn().unwrap())
    }
    fn find(&self, name: &str) -> Option<Running> {
        // Only what lies in the test folder can ever be touched here.
        prep::running(&[], Duration::from_millis(100)).into_iter().find(|r| r.exe == name && Path::new(&r.path).starts_with(&self.dir))
    }
    fn check(&mut self, what: &str, ok: bool, more: String) {
        println!("{} {what} {more}", if ok { "RIGHT" } else { "WRONG" });
        if ok { self.good += 1 } else { self.bad += 1 }
    }
}

pub fn run() {
    let lab = std::env::current_exe().unwrap().parent().unwrap().join("fd-lab.exe");
    let dir = std::env::current_exe().unwrap().parent().unwrap().join("dummies");
    std::fs::create_dir_all(&dir).unwrap();
    let mut t = Test { lab, dir: dir.clone(), good: 0, bad: 0 };
    let file = dir.join("session");
    let _ = std::fs::remove_dir_all(&file);
    let mut s = prep::Session::open(&file);

    let mut children = Vec::new();
    for kind in ["normal", "tray", "asks", "refuses"] {
        children.push(t.start(kind));
    }
    std::thread::sleep(Duration::from_millis(900));
    for (name, _) in &children {
        let Some(r) = t.find(name) else {
            t.check(name, false, "was not found".into());
            continue;
        };
        println!("{name}: {} | windows {:?}", r.uses(), r.windows);
        let a = std::time::Instant::now();
        let c = s.close(&r);
        let took = format!("{c:?} after {:.1} s", a.elapsed().as_secs_f64());
        let ok = match name.as_str() {
            "fd-dummy-normal.exe" | "fd-dummy-tray.exe" => c == prep::Closed::Gone && pids(name).is_empty(),
            "fd-dummy-asks.exe" => matches!(c, prep::Closed::Asks(_)) && !pids(name).is_empty(),
            _ => c == prep::Closed::Stays && !pids(name).is_empty(),
        };
        t.check(name, ok, took);
    }
    let r = t.find("fd-dummy-refuses.exe").unwrap();
    let e = s.end_now(&r);
    t.check("end now", e.is_ok() && pids("fd-dummy-refuses.exe").is_empty(), format!("{e:?}"));

    // Slowing down and back again.
    let r = t.find("fd-dummy-asks.exe").unwrap();
    let pid = r.pids[0].0;
    let before = priority(pid);
    let n = s.slow(&r);
    t.check("slow down", n == 1 && priority(pid) == 0x40, format!("priority {before:#x} -> {:#x}", priority(pid)));

    // Memory: only the test program is asked to hand some back.
    let others: Vec<u32> = nt::processes(false).iter().map(|p| p.pid).filter(|p| *p != pid).collect();
    let had = r.ram_mb;
    let (a, b) = prep::free_ram(&others, false);
    let now = t.find("fd-dummy-asks.exe").unwrap().ram_mb;
    t.check("free memory", now < had * 0.5, format!("the program went from {had:.0} to {now:.0} MB; free RAM {a:.0} -> {b:.0} MB"));

    // The active plan is set again, which changes nothing.
    let plan = power::active().unwrap();
    let e = power::set_active(&plan);
    t.check("power plan", e.is_ok() && power::to_text(&power::active().unwrap()) == power::to_text(&plan), power::name(&plan));

    println!("noted: {}", s.changes.summary());
    drop(s);
    // As after a crash of the app: everything needed is in the file.
    let mut s = prep::Session::open(&file);
    let problems = s.undo(true);
    std::thread::sleep(Duration::from_millis(1500));
    t.check("back to normal speed", priority(pid) == before, format!("{:#x}", priority(pid)));
    let back: Vec<bool> = ["fd-dummy-normal.exe", "fd-dummy-tray.exe", "fd-dummy-refuses.exe"].iter().map(|n| pids(n).len() == 1).collect();
    t.check("opened again", problems.is_empty() && back.iter().all(|b| *b), format!("{back:?} {problems:?}"));
    let titles: Vec<String> = t.find("fd-dummy-tray.exe").map(|r| r.windows).unwrap_or_default();
    t.check("with the same words", titles.iter().any(|w| w.contains("(tray)")), format!("{titles:?}"));
    let levels: Vec<Option<bool>> = pids("fd-dummy-normal.exe").into_iter().map(elevated).collect();
    t.check("with normal rights", levels.iter().all(|l| *l == Some(false)), format!("{levels:?}"));
    t.check("nothing left to undo", prep::Session::open(&file).changes.is_empty(), String::new());

    for n in ["normal", "tray", "asks", "refuses"] {
        if let Some(r) = t.find(&format!("fd-dummy-{n}.exe")) {
            let _ = prep::end_now(&r);
        }
    }
    children.iter_mut().for_each(|c| {
        let _ = c.1.wait();
    });
    let _ = std::fs::remove_dir_all(&dir);
    println!("{} right, {} wrong", t.good, t.bad);
}

fn elevated(pid: u32) -> Option<bool> {
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    // SAFETY: reads one number from the rights of our own test program.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let mut t = std::ptr::null_mut();
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        let ok = OpenProcessToken(h, TOKEN_QUERY, &mut t) != 0 && GetTokenInformation(t, TokenElevation, &mut e as *mut _ as *mut _, 4, &mut n) != 0;
        CloseHandle(t);
        CloseHandle(h);
        ok.then_some(e.TokenIsElevated != 0)
    }
}
