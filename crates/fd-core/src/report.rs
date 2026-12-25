//! Turns the measurements into answers a player can use.

use serde::{Deserialize, Serialize};

use crate::drops::{Drop, Why, drops};
use crate::limits::{CapKind, Limit, Limits, limits, screen, screen_hz};
use crate::model::*;
use crate::programs::{Closing, Kind, driver, learn, nice_name, program};
use crate::stats::{Stats, frames_in_game, mean, median, percentile, seconds_in_game};
use crate::stutter::{Cause, Group, Stutter, groups, rhythm, stutters, vram_full};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    Good,
    #[default]
    Info,
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Area {
    /// What sets the average frame rate.
    Fps,
    Stutter,
    /// Stretches with a lower frame rate.
    Drop,
    Network,
    Setup,
}

/// Something the app can do for the player at the press of a button.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    /// Go to the preparation page with these programs selected.
    Close(Vec<String>),
    FreeMemory,
    /// Open a page of the Windows settings.
    Settings(String),
    /// Change one setting now. Can be taken back.
    Set(Setting),
    Checkup,
}

/// Settings the app can change by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Setting {
    GameMode,
    BackgroundRecording,
    BalancedPlan,
    /// Lets the power plan run the processor at 100%.
    FullSpeed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fix {
    pub text: String,
    pub action: Option<Action>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub area: Area,
    pub title: String,
    pub text: String,
    pub evidence: Vec<String>,
    pub fixes: Vec<Fix>,
    /// Moments in the recording it is about.
    pub times: Vec<f64>,
    /// For ordering findings of the same severity.
    pub weight: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub headline: String,
    pub summary: String,
    pub severity: Severity,
    pub stats: Stats,
    pub limits: Limits,
    pub stutters: Vec<Stutter>,
    pub groups: Vec<Group>,
    pub drops: Vec<Drop>,
    pub findings: Vec<Finding>,
    /// What to keep in mind when reading this report.
    pub notes: Vec<String>,
    /// Parts in which the player was not in the game. They do not count.
    pub away: Vec<(f64, f64)>,
}

fn fix(text: impl Into<String>) -> Fix {
    Fix { text: text.into(), action: None }
}
fn fix_with(text: impl Into<String>, action: Action) -> Fix {
    Fix { text: text.into(), action: Some(action) }
}
fn pct(x: f32) -> String {
    let p = x * 100.0;
    if p > 0.0 && p < 1.0 { "under 1%".into() } else { format!("{p:.0}%") }
}
fn ms(x: f32) -> String {
    if x < 10.0 { format!("{x:.1} ms") } else if x < 1000.0 { format!("{x:.0} ms") } else { format!("{:.1} s", x / 1000.0) }
}
fn gb(mb: f32) -> String {
    if mb < 1000.0 { format!("{mb:.0} MB") } else { format!("{:.1} GB", mb / 1024.0) }
}
fn count(n: u32, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}
fn times(n: u32) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}
fn clock(s: f64) -> String {
    format!("{}:{:02}", s as u64 / 60, s as u64 % 60)
}
fn ghz(mhz: f32) -> String {
    format!("{:.2} GHz", mhz / 1000.0)
}

/// Background programs worth closing, by how much processor time they took.
fn closable(r: &Recording) -> Vec<String> {
    let all = r.total.len_ms * r.system.threads.max(1) as f32;
    let mut v: Vec<String> = Vec::new();
    for o in &r.total.others {
        let ok = program(&o.name).is_none_or(|k| k.closing != Closing::Never);
        if ok && o.ms > all * 0.004 && !o.name.starts_with("process ") && !v.contains(&o.name) {
            v.push(o.name.clone());
        }
    }
    v.truncate(6);
    v
}

fn names(v: &[String]) -> String {
    let mut n: Vec<String> = Vec::new();
    for x in v.iter().map(|x| nice_name(x)) {
        if !n.contains(&x) {
            n.push(x);
        }
    }
    match n.len() {
        0 => String::new(),
        1 => n[0].clone(),
        k => format!("{} and {}", n[..k - 1].join(", "), n[k - 1]),
    }
}

struct Ctx<'a> {
    r: &'a Recording,
    stats: Stats,
    limits: Limits,
    hz: f32,
    /// Seconds of play.
    play: Vec<&'a Second>,
}

impl Ctx<'_> {
    fn card(&self) -> Option<&GpuInfo> {
        self.r.game.gpu.and_then(|i| self.r.system.gpus.get(i))
    }
    fn card_name(&self) -> String {
        self.card().map_or("graphics card".into(), |g| short_card(&g.name))
    }
    fn avg(&self, f: impl Fn(&Second) -> f32) -> f32 {
        mean(self.play.iter().map(|s| f(s)))
    }
    fn gpu(&self, f: impl Fn(&GpuSample) -> f32) -> f32 {
        let i = self.r.game.gpu.unwrap_or(0);
        mean(self.play.iter().filter_map(|s| s.gpus.get(i)).map(f))
    }
    /// How much of the time the graphics card really worked for the game.
    fn gpu_busy(&self) -> f32 {
        self.avg(|s| s.card.as_ref().filter(|c| c.game_ms > 0.0).map_or(s.b.frac(s.b.gpu_ms), |c| c.frac(c.game_ms)))
    }
    /// How much of the time the game had work on the card, running or standing in line.
    fn gpu_queued(&self) -> f32 {
        self.avg(|s| s.b.frac(s.b.gpu_ms))
    }
    /// Other programs on the graphics card with their share of it, largest first.
    fn guests(&self) -> Vec<(String, f32)> {
        let mut v: Vec<(String, f32)> = Vec::new();
        let mut add = |name: &str, x: f32| match v.iter_mut().find(|g| g.0 == name) {
            Some(g) => g.1 += x,
            None => v.push((name.to_string(), x)),
        };
        let mut n = 0;
        for s in &self.play {
            if let Some(c) = &s.card {
                n += 1;
                c.others.iter().for_each(|o| add(&o.name, c.frac(o.ms)));
            }
        }
        if n == 0 {
            n = self.play.len();
            self.play.iter().for_each(|s| s.b.gpu_others.iter().for_each(|o| add(&o.name, s.b.frac(o.ms))));
        }
        v.iter_mut().for_each(|g| g.1 /= n.max(1) as f32);
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v
    }
    fn others_load(&self) -> f32 {
        let t = self.r.system.threads.max(1) as f32;
        self.avg(|s| s.b.other_cpu_ms / (s.b.len_ms.max(1.0) * t))
    }
    /// How bad an average frame rate is, for this screen.
    fn fps_severity(&self) -> Severity {
        let goal = if self.hz > 0.0 { self.hz.clamp(60.0, 120.0) } else { 60.0 };
        match self.stats.fps {
            f if f < 40.0 => Severity::High,
            f if f < 58.0 => Severity::Medium,
            f if f < goal * 0.8 => Severity::Low,
            _ => Severity::Info,
        }
    }
    fn card_state(&self) -> Option<String> {
        let (mhz, temp, watt) = (self.gpu(|g| g.core_mhz), self.gpu(|g| g.temp_c), self.gpu(|g| g.power_w));
        if mhz <= 0.0 {
            return None;
        }
        let mut s = format!("{} ran at {mhz:.0} MHz", self.card_name());
        if temp > 0.0 {
            s += &format!(", {temp:.0} °C");
        }
        if watt > 0.0 {
            s += &format!(", {watt:.0} W");
        }
        Some(s)
    }
}

/// "RTX 5080" instead of "NVIDIA GeForce RTX 5080".
pub fn short_card(name: &str) -> String {
    let mut s = name;
    for p in ["NVIDIA ", "GeForce ", "AMD ", "Intel(R) ", "Intel "] {
        s = s.strip_prefix(p).unwrap_or(s);
    }
    s.replace("(TM)", "").replace("(R)", "").trim().to_string()
}

/// What sets the average frame rate.
fn fps_finding(c: &Ctx) -> Option<Finding> {
    let (s, l) = (&c.stats, &c.limits);
    let main = l.main()?;
    let share = l.share(main);
    let mut sev = c.fps_severity();
    let mut evidence = Vec::new();
    let mut fixes = Vec::new();
    let close = closable(c.r);
    let busy = c.gpu_busy();
    let can = |who: &str, fps: f32| match fps {
        f if f <= 0.0 => None,
        // Above that the number means nothing any more.
        f if f > 1000.0 => Some(format!("The {who} needs less than 1 ms for each frame")),
        f => Some(format!("The {who} needs {} for each frame, enough for about {f:.0} FPS", ms(1000.0 / f))),
    };
    let (card_can, cpu_can) = (can("graphics card", l.gpu_fps), can("processor", l.cpu_fps));
    let card_was = |only: &str| if busy < 0.01 { "The graphics card had almost nothing to do".to_string() } else { format!("The graphics card was {only}{} busy", pct(busy)) };
    let (title, mut text);
    match main {
        Limit::Gpu => {
            title = "Your graphics card is the limit".to_string();
            let more = c.hz > 0.0 && s.fps > c.hz * 1.2;
            text = format!(
                "{} the game was ready and had to wait for the card. That is normal for a game without a frame limit. {}",
                if share > 0.95 { "All the time".to_string() } else { format!("{} of the time", capital(&pct(share))) },
                if more { format!("It already makes more pictures than your screen can show ({:.0} a second).", c.hz) } else { "More FPS can only come from giving the card less to do.".into() }
            );
            if more {
                fixes.push(fix(format!("Set a frame limit just below {:.0} FPS in the game or the graphics driver. The card then runs cooler and quieter, and frames come more evenly.", c.hz)));
            }
            evidence.push(format!("The card had work from this game {} of the time", pct(c.gpu_queued())));
            evidence.extend(card_can);
            if l.cpu_fps > s.fps * 1.15 {
                evidence.extend(cpu_can);
            }
            evidence.extend(c.card_state());
            fixes.push(fix("Turn on DLSS, FSR or XeSS in the game's settings, in Quality or Balanced mode."));
            fixes.push(fix("Lower the settings that load the card most: ray tracing, resolution, shadows, reflections and volumetric effects."));
        }
        Limit::Cpu | Limit::CpuAll => {
            let one = main == Limit::Cpu;
            title = if one { "Your processor is the limit" } else { "The game fills every core of your processor" }.to_string();
            text = if one {
                format!(
                    "{} of the time the game waited for its own calculations, which mostly run on one core at a time. The graphics card had time to spare, so a lower resolution or DLSS will hardly help.",
                    pct(share)
                )
            } else {
                "All cores were busy, mostly with the game. The graphics card had time to spare, so a lower resolution or DLSS will hardly help.".to_string()
            };
            if let Some(t) = c.r.total.trail.threads.first()
                && one
            {
                let part = c.r.total.trail.frac(t.ms);
                let name = if t.name.starts_with("thread ") { "The busiest thread".to_string() } else { format!("The game's thread \"{}\"", t.name) };
                evidence.push(format!("{name} set the pace {} of the time", pct(part)));
            }
            let crowd = c.others_load();
            if crowd > 0.25 {
                text += &format!(" Other programs used {} of the processor at the same time, which makes every core slower.", pct(crowd));
                let all = c.r.total.len_ms * c.r.system.threads.max(1) as f32;
                for o in c.r.total.others.iter().take(3).filter(|o| o.ms > all * 0.03) {
                    evidence.push(format!("{}: {} of the processor", nice_name(&o.name), pct(o.ms / all)));
                }
            }
            evidence.push(card_was("only "));
            evidence.extend(cpu_can);
            if l.gpu_fps > s.fps * 1.1 {
                evidence.extend(card_can);
            }
            let mhz = c.avg(|s| s.cpu_mhz);
            if mhz > 0.0 {
                evidence.push(format!("{} ran at {}", short_cpu(&c.r.system.cpu), ghz(mhz)));
            }
            fixes.push(fix("Lower the settings that load the processor: view distance, number of people or cars, physics, foliage and ray tracing."));
            fixes.push(fix("If the game has frame generation (DLSS or FSR), turn it on. It adds frames without the processor."));
            let y = &c.r.system;
            if y.ram_rated_mhz > 0.0 && y.ram_mhz > 0.0 && y.ram_mhz < y.ram_rated_mhz * 0.95 {
                fixes.push(fix(format!(
                    "Your RAM runs at {:.0} but is made for {:.0}. Turn on EXPO or XMP in the BIOS, unless this PC crashes at times. In games held back by the processor this often gives several percent.",
                    y.ram_mhz, y.ram_rated_mhz
                )));
            }
            if !close.is_empty() && crowd > 0.05 {
                let f = fix_with(format!("Close {} before you play.", names(&close)), Action::Close(close));
                fixes.insert(if crowd > 0.25 { 0 } else { fixes.len() }, f);
            }
        }
        Limit::Background => {
            title = "Other programs slow the game down".to_string();
            text = format!(
                "They used {} of the processor while you played, so the game often had to wait for a free core. This is the first thing to fix: everything else is hard to judge until these programs are closed.",
                pct(c.others_load())
            );
            sev = sev.max(Severity::Medium);
            let all = c.r.total.len_ms * c.r.system.threads.max(1) as f32;
            for o in c.r.total.others.iter().take(5).filter(|o| o.ms > all * 0.01) {
                evidence.push(format!("{}: {} of the processor", nice_name(&o.name), pct(o.ms / all)));
            }
            if !close.is_empty() {
                fixes.push(fix_with(format!("Close {} before you play.", names(&close)), Action::Close(close)));
            }
            if let Some(o) = c.r.total.others.first()
                && let Some(t) = system_tip(&o.name)
            {
                fixes.push(fix(t));
            }
        }
        Limit::Cap => {
            let cap = l.cap?;
            let fps = cap.fps;
            let free = l.gpu_fps.min(if l.cpu_fps > 0.0 { l.cpu_fps } else { f32::MAX });
            let step = if c.hz > 0.0 { 1000.0 / c.hz } else { 0.0 };
            sev = Severity::Good;
            match cap.kind {
                CapKind::VSync => {
                    title = "The game is as fast as your screen".to_string();
                    text = format!("VSync holds it at {fps:.0} FPS, the most your screen can show. The graphics card and the processor both have time to spare.");
                }
                CapKind::Screen => {
                    title = "The game is as fast as your screen".to_string();
                    text = format!(
                        "It runs at {fps:.0} FPS, the most your screen can show. The graphics card and the processor both have time to spare. The game did not ask for VSync itself: it is turned on in the graphics driver, or Windows does it because the game runs in a window."
                    );
                }
                CapKind::VariableRefresh => {
                    title = "The game is held just under your screen's limit".to_string();
                    text = format!(
                        "It runs at {fps:.0} FPS on a {:.0} Hz screen. NVIDIA Reflex and similar features do this on purpose, because it gives the smoothest picture with G-SYNC or FreeSync.",
                        c.hz
                    );
                }
                CapKind::VSyncStep(n) => {
                    let need = 1000.0 / l.gpu_fps.max(1.0);
                    title = format!("VSync cuts the game to {fps:.0} FPS");
                    if need > step * 0.85 {
                        sev = Severity::Medium;
                        text = format!(
                            "The graphics card needs {} for a frame, but the screen wants a new one every {}. With VSync on, a frame that comes too late waits for the next refresh, so the rate drops to {} of what the screen can do.",
                            ms(need),
                            ms(step),
                            fraction(n)
                        );
                        fixes.push(fix("Turn VSync off in the game. If your screen has G-SYNC or FreeSync, turn that on instead."));
                        fixes.push(fix(format!("Or lower graphics settings until a frame takes less than {}.", ms(step))));
                    } else {
                        sev = Severity::Low;
                        text = format!("It shows each picture for {n} refreshes of your {:.0} Hz screen. The game would be able to run faster.", c.hz);
                        fixes.push(fix("Look in the game's video settings for VSync or a frame limit such as \"half refresh rate\"."));
                    }
                }
                CapKind::VSyncOther => {
                    title = format!("The game waits for your screen at {fps:.0} FPS");
                    text = "VSync is on, so every frame waits until the screen is ready for it. The screen did not run at its full rate here, which happens with G-SYNC or FreeSync, or when another window sets the pace.".to_string();
                    if fps < c.hz * 0.75 {
                        sev = Severity::Low;
                        fixes.push(fix("Turn VSync off in the game and use a frame limit just under your screen's rate instead."));
                        fixes.push(fix("Use the game's fullscreen mode, and close other windows that show moving pictures."));
                    }
                }
                CapKind::Limiter => {
                    let near = c.hz <= 0.0 || fps >= c.hz * 0.88;
                    title = format!("A frame limit holds the game at {fps:.0} FPS");
                    if near {
                        text = "Neither the graphics card nor the processor is at its limit, so the game runs evenly. That is a good setting.".to_string();
                    } else {
                        sev = if fps < 58.0 { Severity::Medium } else { Severity::Low };
                        text = format!(
                            "Something keeps the game from going faster: a setting in the game, in the graphics driver, or a tool. Your screen could show up to {:.0} FPS.",
                            c.hz
                        );
                        if c.r.loaded.iter().any(|m| m.starts_with("rtsshooks")) {
                            fixes.push(fix("RivaTuner Statistics Server is active in this game. Check its \"Framerate limit\"."));
                        }
                        fixes.push(fix("Look for a frame limit or VSync in the game's video settings."));
                        fixes.push(match c.card().map(|g| g.vendor.as_str()) {
                            Some("AMD") => fix("In AMD Software, check Radeon Chill and Frame Rate Target Control."),
                            _ => fix("In the NVIDIA app or Control Panel, check \"Max Frame Rate\" and \"Background Application Max Frame Rate\"."),
                        });
                    }
                }
            }
            if free > fps * 1.05 {
                evidence.push(format!("Without the limit {} would be possible", l.reach(free)));
            }
            evidence.push(card_was(""));
            evidence.extend(c.card_state());
        }
        Limit::Disk => {
            title = "The game keeps waiting for the disk".to_string();
            text = "Most of the time was spent reading data. This is normal on a loading screen, but not while you play.".to_string();
            sev = sev.max(Severity::Medium);
            fixes.extend(disk_fixes(c.r, c.play.iter().map(|s| s.b.disk_max_ms).fold(0.0, f32::max)));
        }
        Limit::Memory => {
            title = "Your PC has run out of RAM".to_string();
            text = "Windows moved parts of the game to the disk and had to fetch them back all the time.".to_string();
            sev = Severity::High;
            fixes.extend(memory_fixes(c.r));
        }
        Limit::Waiting => {
            let t = &c.r.total.trail;
            title = "The game spends its time waiting".to_string();
            text = "Neither the graphics card nor the processor was at its limit.".to_string();
            if let Some(o) = t.others.first().filter(|_| t.frac(t.other_ms) > 0.2) {
                text += &format!(" The game waited for {} instead.", nice_name(&o.name));
                evidence.push(format!("{} held it up {} of the time", nice_name(&o.name), pct(t.frac(o.ms))));
            } else {
                text += " It waited for something inside the game that cannot be seen from outside, such as its server or its own timers.";
            }
            fixes.push(fix("Restart the game and the PC, then record again."));
        }
    }
    if share < 0.7
        && let Some(second) = l.shares.get(1).filter(|x| x.1 > 0.12)
    {
        text += &format!(" In {} of the time it was something else: {}.", pct(second.1), second.0.label().to_lowercase());
    }
    if main == Limit::Gpu {
        let guests = c.guests();
        let sum: f32 = guests.iter().map(|g| g.1).sum();
        if sum > 0.05 {
            evidence.push(format!("Other programs used {} of the card, most of it {}", pct(sum), nice_name(&guests[0].0)));
        }
    }
    Some(Finding { id: format!("limit-{main:?}").to_lowercase(), severity: sev, area: Area::Fps, title, text, evidence, fixes, times: vec![], weight: share })
}

fn fraction(n: u32) -> String {
    match n {
        2 => "half".into(),
        3 => "a third".into(),
        4 => "a quarter".into(),
        n => format!("1/{n}"),
    }
}

fn short_cpu(name: &str) -> String {
    let s = name.replace("(R)", "").replace("(TM)", "").replace("Processor", "");
    let s = s.split('@').next().unwrap_or("").split(" with ").next().unwrap_or("");
    let words: Vec<&str> = s.split_whitespace().filter(|w| !w.ends_with("-Core") && *w != "CPU").collect();
    if words.is_empty() { "The processor".into() } else { words.join(" ") }
}

/// Advice for parts of Windows that cannot simply be closed.
fn system_tip(exe: &str) -> Option<&'static str> {
    match program(exe)?.kind {
        Kind::Update => Some("Windows is installing updates. Let it finish and restart the PC, then play."),
        Kind::Security => Some("Your virus scanner is checking files. Let it finish, or plan its scans for times when you are not playing."),
        _ if exe.eq_ignore_ascii_case("searchindexer.exe") => Some("Windows Search is building its index. Let it finish, or pause it on the preparation page."),
        _ => None,
    }
}

/// `slowest` is how long the longest read took, in milliseconds.
fn disk_fixes(r: &Recording, slowest: f32) -> Vec<Fix> {
    let mut v = Vec::new();
    let health = "Keep at least 10% of the drive free, and look at its health in the check-up.";
    if r.game.on_hdd {
        v.push(fix(format!("The game is on a hard disk ({}). Move it to an SSD. This makes the biggest difference.", r.game.drive)));
    } else if slowest > 40.0 {
        v.push(fix(format!("{} for one read is slow for an SSD. {health}", ms(slowest))).with(Action::Checkup));
    }
    v.push(fix("Lower texture quality in the game, so that less has to be loaded."));
    v.push(fix("Pause downloads, updates and cloud sync while you play."));
    if !r.game.on_hdd && slowest <= 40.0 {
        v.push(fix(health).with(Action::Checkup));
    }
    v
}

impl Fix {
    fn with(mut self, a: Action) -> Fix {
        self.action = Some(a);
        self
    }
}

fn memory_fixes(r: &Recording) -> Vec<Fix> {
    let mut v = Vec::new();
    let users: Vec<String> = r
        .ram_users
        .iter()
        .filter(|u| u.ms > 300.0 && u.name != r.game.exe && program(&u.name).is_none_or(|k| k.closing != Closing::Never))
        .map(|u| u.name.clone())
        .take(4)
        .collect();
    if !users.is_empty() {
        v.push(fix_with(format!("Close {}. They hold the most RAM.", names(&users)), Action::Close(users)));
    }
    v.push(fix_with("Free up RAM before you start the game.", Action::FreeMemory));
    v.push(fix("Lower texture quality in the game."));
    let total = r.system.ram_gb;
    if total > 0.0 && total < 31.0 {
        v.push(fix(format!("With {total:.0} GB, more RAM would help. 32 GB is plenty for current games.")));
    }
    v
}

/// One finding for each cause of stutters.
fn stutter_finding(c: &Ctx, g: &Group, list: &[Stutter]) -> Finding {
    let r = c.r;
    let minutes = (c.stats.seconds / 60.0).max(0.25);
    let cost = g.extra_ms / minutes;
    let mut sev = if cost > 500.0 || (g.worst_ms > 300.0 && g.count > 1) {
        Severity::High
    } else if cost > 100.0 || g.worst_ms > 120.0 {
        Severity::Medium
    } else {
        Severity::Low
    };
    let worst = list.iter().filter(|s| *s.cause() == g.cause).max_by(|a, b| a.worst_ms.total_cmp(&b.worst_ms));
    let spike = worst.and_then(|w| r.spikes.get(w.spike));
    let normal = worst.map_or(c.stats.median_ms, |w| w.normal_ms);
    let mut evidence = vec![format!("{} in {}, the longest frame took {} (normal is {})", capital(&times(g.count)), span(c.stats.seconds), ms(g.worst_ms), ms(normal))];
    let mut fixes = Vec::new();
    let n = times(g.count);
    let beat = rhythm(&g.times);
    let id: String;
    let (title, text): (String, String) = match &g.cause {
        Cause::Shaders => {
            id = "stutter-shaders".into();
            let misses: u32 = list.iter().filter(|s| s.cause() == &g.cause).filter_map(|s| r.spikes.get(s.spike)).map(|s| s.b.shader_misses).sum();
            if misses > 0 {
                evidence.push(format!("{} built from scratch during these moments", count(misses, "shader was", "shaders were")));
            }
            fixes.push(fix("If the game offers to build its shaders in the menu or at the start, let it finish before you play."));
            if c.card().is_some_and(|g| g.vendor == "NVIDIA") {
                fixes.push(fix("In the NVIDIA app or Control Panel, set \"Shader Cache Size\" to 10 GB or more, so that finished shaders are kept."));
            }
            fixes.push(fix("Keep playing: each effect causes this only the first time. A new graphics driver starts it over again."));
            (
                "Stutters from shaders being built".into(),
                format!("Shaders are small programs for the graphics card. This game builds them at the moment it first needs them, and the picture stops until they are ready. That happened {n}."),
            )
        }
        Cause::Garbage => {
            id = "stutter-garbage".into();
            fixes.push(fix("Restart the game after a few hours of play, and use fewer mods if you have any."));
            fixes.push(fix("Look for a game update. Only the developers can fix this at the root."));
            ("The game stops to clean up its memory".into(), format!("The game's engine has to clear out unused memory now and then, and everything waits for it. That happened {n}."))
        }
        Cause::GameWork => {
            id = "stutter-game".into();
            if let Some(m) = spike.and_then(|s| s.b.trail.modules.first()) {
                evidence.push(format!("At the worst moment the processor was busy inside {}", m.name));
            }
            fixes.push(fix("Lower the settings that load the processor: view distance, number of people or cars, physics."));
            fixes.push(fix("If you use mods, try without them."));
            fixes.push(fix("Look for a game update. If nothing helps, only the developers can fix it."));
            (
                "The game itself causes stutters".into(),
                format!("{} the game suddenly had much more to calculate, for example to load a new area or to save. Nothing else on your PC was in the way.", capital(&n)),
            )
        }
        Cause::DriverWork => {
            id = "stutter-graphics-driver".into();
            fixes.push(fix("Install the latest graphics driver, or go back one version if this began after an update."));
            fixes.push(fix("Keep playing: this often comes from shaders and textures being prepared, which happens only the first time."));
            ("Stutters from the graphics driver".into(), format!("{} the graphics driver kept the processor busy. This is typical when new textures or effects appear for the first time.", capital(&n)))
        }
        Cause::GpuWork => {
            id = "stutter-gpu".into();
            fixes.push(fix("Lower effects that come and go: explosions and particles, volumetric fog, ray tracing, shadows."));
            fixes.push(fix(format!("A frame limit a little below your average, for example {:.0} FPS, gives the card some reserve.", (c.stats.low1.max(c.stats.fps * 0.7)).round())));
            ("Some frames are too much for the graphics card".into(), format!("{} a single picture took the card far longer than usual, for example because of an explosion or a sudden change of view.", capital(&n)))
        }
        Cause::GpuClock => {
            id = "stutter-gpu-clock".into();
            fixes.push(fix("In the NVIDIA app or AMD Software, set the power mode for this game to maximum performance."));
            ("The graphics card had dozed off".into(), format!("{} the card had lowered its clock and needed a moment to speed up again.", capital(&n)))
        }
        Cause::VramFull => {
            id = "vram".into();
            sev = sev.max(Severity::Medium);
            fixes.push(fix("Lower texture quality by one step. This frees the most graphics memory and is barely visible."));
            fixes.push(fix("Close other programs that use the graphics card, such as browsers."));
            ("Graphics memory is full".into(), format!("{} the card had to move data in and out of its memory because there was no room left.", capital(&n)))
        }
        Cause::GpuProgram(p) => {
            id = "stutter-gpu-program".into();
            fixes.extend(free_the_card(p));
            (format!("{} gets in the way on the graphics card", nice_name(p)), format!("{} the card was busy with {} while the game had to wait.", capital(&n), nice_name(p)))
        }
        Cause::Background(p) => {
            id = "stutter-background".into();
            sev = sev.max(Severity::Medium);
            let k = program(p);
            if k.is_none_or(|k| k.closing != Closing::Never) {
                fixes.push(fix_with(format!("Close {} before you play.", nice_name(p)), Action::Close(vec![p.clone()])));
            }
            if let Some(t) = system_tip(p) {
                fixes.push(fix(t));
            }
            if let Some(s) = spike {
                evidence.push(format!("At the worst moment it used {} of the processor", pct(s.b.others.first().map_or(0.0, |o| o.ms) / (s.b.len_ms.max(0.1) * r.system.threads.max(1) as f32))));
            }
            if fixes.is_empty() {
                fixes.push(fix("Restart the PC. If it happens again, look on the check-up page for what this program is doing.").with(Action::Checkup));
            }
            (format!("{} takes the processor away from the game", nice_name(p)), format!("{} the game was ready to go on, but {} had all the cores.", capital(&n), nice_name(p)))
        }
        Cause::CpuFull => {
            id = "stutter-cpu-full".into();
            fixes.push(fix("Lower the settings that load the processor: view distance, number of people or cars, physics."));
            fixes.push(fix("Close programs in the background so that the game has every core to itself.").with(Action::Close(closable(r))));
            ("The game overloads the processor for a moment".into(), format!("{} the game wanted to do more things at once than your processor has cores.", capital(&n)))
        }
        Cause::MemoryFull => {
            id = "memory".into();
            sev = Severity::High;
            fixes.extend(memory_fixes(r));
            if let Some(s) = lowest_ram(c) {
                evidence.push(format!("Only {} of RAM were free at the lowest point", gb(s)));
            }
            ("Your PC runs out of RAM".into(), format!("{} the game had to wait because Windows had moved part of its memory to the disk.", capital(&n)))
        }
        Cause::Loading => {
            id = "stutter-loading".into();
            if let Some(f) = spike.and_then(|s| s.b.files.first()) {
                evidence.push(format!("Slowest read at the worst moment: {} from {}", ms(f.max_ms), file_name(&f.path)));
            }
            fixes.extend(disk_fixes(r, spike.and_then(|s| s.b.files.first()).map_or(0.0, |f| f.max_ms)));
            ("The game stops to load data".into(), format!("{} the game waited for files from the disk before it could go on.", capital(&n)))
        }
        Cause::DiskBusy(p) => {
            id = "stutter-disk-busy".into();
            sev = sev.max(Severity::Medium);
            let k = program(p);
            if k.is_none_or(|k| k.closing != Closing::Never) {
                fixes.push(fix_with(format!("Close {} while you play.", nice_name(p)), Action::Close(vec![p.clone()])));
            }
            fixes.push(fix(system_tip(p).unwrap_or("Pause downloads, updates and cloud sync while you play.")));
            (format!("{} keeps the disk busy", nice_name(p)), format!("{} the game waited for its files while {} was reading or writing a lot.", capital(&n), nice_name(p)))
        }
        Cause::Driver(d) => {
            id = "stutter-driver".into();
            sev = sev.max(Severity::Medium);
            let (part, tip) = driver(d);
            if let Some(x) = spike.and_then(|s| s.b.drivers.iter().find(|x| x.name == *d)) {
                evidence.push(format!("{d} blocked a core for up to {} in one go", ms(x.max_ms)));
            }
            fixes.push(fix(tip));
            let part = if part == "a driver" { format!("The driver {d}") } else { format!("{} ({d})", capital(part)) };
            (format!("{} causes stutters", part.replace("The driver ", "Driver ")), format!("{} {} interrupted the processor for so long that the game had to wait.", capital(&n), lower_first(&part)))
        }
        Cause::Program(p) => {
            id = "stutter-waited-for".into();
            let k = program(p);
            let who = nice_name(p);
            match k.map(|k| k.kind) {
                Some(Kind::AntiCheat) => fixes.push(fix("Restart the PC and update the game. The anti-cheat cannot be turned off for games that need it.")),
                Some(Kind::Security) => fixes.push(fix(format!("Let {who} finish its scan. You can also exclude the game's folder from scanning, if you trust where the game came from."))),
                Some(Kind::Windows) | None if p.eq_ignore_ascii_case("system") => fixes.push(fix("Restart the PC and install waiting Windows and driver updates.")),
                _ if k.is_none_or(|k| k.closing != Closing::Never) => fixes.push(fix_with(format!("Close {who} while you play."), Action::Close(vec![p.clone()]))),
                _ => fixes.push(fix("Restart the PC and install waiting Windows updates.")),
            }
            (format!("The game has to wait for {who}"), format!("{} the game asked {who} for something and could not go on until the answer came.", capital(&n)))
        }
        Cause::Overlay(o) => {
            id = "stutter-overlay".into();
            sev = sev.max(Severity::Medium);
            fixes.push(fix(format!("Turn off {} for this game.", the(o))));
            (format!("{} causes stutters", capital(&the(o))), format!("{} code of {} ran inside the game for much longer than usual.", capital(&n), the(o)))
        }
        Cause::AntiCheat(o) => {
            id = "stutter-anticheat".into();
            fixes.push(fix("Restart the PC and update the game. The anti-cheat cannot be turned off for games that need it."));
            (format!("{o} causes stutters"), format!("{} the game's protection ran for much longer than usual.", capital(&n)))
        }
        Cause::Refresh => {
            id = "stutter-refresh".into();
            sev = sev.min(Severity::Medium);
            fixes.push(fix("Turn VSync off and use G-SYNC or FreeSync if your screen has it."));
            fixes.push(fix("Or lower the settings a little, so that every frame is ready in time."));
            ("Frames just miss the screen's refresh".into(), format!("{} a frame was ready slightly too late. With VSync on it then waits for the next refresh, which doubles its length.", capital(&n)))
        }
        Cause::Screen => {
            id = "stutter-screen".into();
            sev = sev.min(Severity::Medium);
            fixes.push(fix("Use the game's fullscreen mode, so that Windows does not have to mix it with other windows."));
            fixes.push(fix("Close or minimise other windows that show video or animations, also on a second screen."));
            ("Finished pictures reach the screen late".into(), format!("{} the game and the graphics card were done in time, but Windows showed the picture later than usual.", capital(&n)))
        }
        Cause::Pause => {
            id = "stutter-pause".into();
            sev = sev.min(Severity::Medium);
            fixes.push(fix("Look for a game update, and try the game without mods."));
            ("The game pauses itself".into(), format!("{} the game waited for a timer or for one of its own parts, while the processor, graphics card and disk were free. This often happens on area changes, or while waiting for the game server.", capital(&n)))
        }
        Cause::AltTab => {
            id = "stutter-alttab".into();
            sev = Severity::Info;
            ("Switching windows".into(), format!("{} the game was interrupted because you went to another window or came back.", capital(&n)))
        }
        Cause::Unknown => {
            id = "stutter-unknown".into();
            sev = sev.min(Severity::Medium);
            fixes.push(fix("Record again with fewer programs open, and for a little longer."));
            ("Stutters without a clear cause".into(), format!("{} a frame took too long, but the measurements do not show why.", capital(&n)))
        }
    };
    let mut text = text;
    if let Some(b) = beat {
        text += &format!(" It repeats every {} like clockwork.", if b < 1.95 { format!("{b:.1} seconds") } else { format!("{b:.0} seconds") });
        if matches!(g.cause, Cause::Background(_) | Cause::Program(_) | Cause::Unknown | Cause::Driver(_)) {
            text += " Monitoring and lighting programs often work at such a fixed beat.";
        }
    }
    if g.sure < 0.6 && !matches!(g.cause, Cause::Unknown | Cause::AltTab) {
        evidence.push(format!("This explains {} of the delay; other things added to it", pct(g.sure)));
    }
    let mut mine = list.iter().filter(|s| *s.cause() == g.cause).filter_map(|s| r.spikes.get(s.spike)).peekable();
    if mine.peek().is_some() && mine.all(|s| s.screen) {
        evidence.push("The game sent its frames in time, so an FPS counter hardly shows this. You see it on the screen".into());
    }
    // One short hitch is worth a line, but not an alarm.
    if g.count == 1 && g.worst_ms < 100.0 {
        sev = sev.min(Severity::Info);
    }
    let marked = list.iter().filter(|s| s.marked && *s.cause() == g.cause).count() as u32;
    if marked > 0 {
        evidence.push(format!("You marked {} of these moments yourself", marked));
        sev = sev.max(Severity::Medium);
    }
    Finding { id, severity: sev, area: Area::Stutter, title, text, evidence, fixes, times: g.times.clone(), weight: g.extra_ms / 100.0 }
}

fn the(name: &str) -> String {
    if name.contains("overlay") || name.contains("capture") { format!("the {name}") } else { name.to_string() }
}
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}
fn lower_first(s: &str) -> String {
    if s.starts_with("The ") { format!("t{}", &s[1..]) } else { s.to_string() }
}
fn span(seconds: f32) -> String {
    if seconds < 100.0 { format!("{seconds:.0} seconds") } else { format!("{:.0} minutes", seconds / 60.0) }
}
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}
fn lowest_ram(c: &Ctx) -> Option<f32> {
    c.play.iter().map(|s| s.ram_avail_mb).filter(|m| *m > 0.0).min_by(f32::total_cmp)
}

fn drop_findings(c: &Ctx, list: &[Drop]) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    let mut seen: Vec<(std::mem::Discriminant<Why>, usize)> = Vec::new();
    for d in list {
        let key = std::mem::discriminant(&d.why);
        let line = format!("{} to {}: {:.0} FPS instead of {:.0}", clock(d.from), clock(d.to), d.fps, d.usual);
        if let Some((_, i)) = seen.iter().find(|s| s.0 == key) {
            let f = &mut out[*i];
            f.times.push(d.from);
            f.weight += (d.to - d.from) as f32;
            if f.evidence.len() < 6 {
                f.evidence.push(line);
            }
            continue;
        }
        let lost = 1.0 - d.fps / d.usual.max(1.0);
        let mut sev = if lost > 0.5 && d.fps < 60.0 { Severity::Medium } else { Severity::Low };
        let mut evidence = vec![line];
        let mut fixes = Vec::new();
        let (title, text): (&str, String) = match &d.why {
            Why::HeavierPicture => {
                fixes.push(fix("Lower settings that matter in busy scenes: shadows, volumetric effects, foliage, ray tracing."));
                ("Some places are harder for the graphics card", "The frame rate fell because the picture had more in it. Nothing was wrong with your PC at that time.".into())
            }
            Why::HeavierGame => {
                fixes.push(fix("Lower view distance and the number of people or cars."));
                ("Some places are harder for the processor", "The frame rate fell because the game had more to calculate there, as in cities or big fights.".into())
            }
            Why::Background(p) => {
                sev = Severity::Medium;
                if program(p).is_none_or(|k| k.closing != Closing::Never) {
                    fixes.push(fix_with(format!("Close {} before you play.", nice_name(p)), Action::Close(vec![p.clone()])));
                }
                fixes.extend(system_tip(p).map(fix));
                ("A program in the background slowed the game", format!("{} started to use a lot of the processor.", nice_name(p)))
            }
            Why::GpuProgram(p) => {
                sev = Severity::Medium;
                fixes.extend(free_the_card(p));
                ("Another program used the graphics card", format!("{} took part of the card for itself.", nice_name(p)))
            }
            Why::GpuClock { from, to, heat } => {
                sev = Severity::High;
                evidence.push(format!("The card's clock fell from {from:.0} to {to:.0} MHz"));
                fixes.extend(if *heat { heat_fixes() } else { vec![fix("Check that the card's power cables sit firmly, and set the power mode to maximum performance.")] });
                (
                    "The graphics card slowed down",
                    if *heat { "It got too hot and lowered its clock to protect itself.".into() } else { "It lowered its clock although there was plenty to do. This points to its power supply or a power setting.".into() },
                )
            }
            Why::CpuClock { from, to } => {
                sev = Severity::High;
                evidence.push(format!("The processor's clock fell from {} to {}", ghz(*from), ghz(*to)));
                fixes.push(fix("Clean the cooler and check that its fan or pump runs. On a laptop, play with the charger plugged in."));
                fixes.push(fix("Look at the power settings in the check-up.").with(Action::Checkup));
                ("The processor slowed down", "It lowered its clock while the game needed it. The usual reasons are heat, or a power setting.".into())
            }
            Why::VramFull => {
                sev = Severity::High;
                fixes.push(fix("Lower texture quality by one step."));
                ("Graphics memory ran full", "From then on the card had to fetch data from normal RAM, which is many times slower.".into())
            }
            Why::MemoryFull => {
                sev = Severity::High;
                fixes.extend(memory_fixes(c.r));
                ("RAM ran full", "Windows had to move parts of the game to the disk and back.".into())
            }
            Why::Loading => {
                sev = Severity::Low;
                fixes.extend(disk_fixes(c.r, c.play.iter().map(|s| s.b.disk_max_ms).fold(0.0, f32::max)));
                ("The game was loading", "The frame rate fell while the game read data from the disk.".into())
            }
            Why::Held(fps) => {
                sev = Severity::Info;
                ("The game held a lower rate by itself", format!("It ran at a steady {fps:.0} FPS there. Games do this in menus and films, so this is most likely on purpose."))
            }
            Why::Unknown => ("The frame rate dropped for a while", "The measurements do not show a single clear reason.".into()),
        };
        seen.push((key, out.len()));
        out.push(Finding {
            id: format!("drop-{}", out.len()),
            severity: sev,
            area: Area::Drop,
            title: title.into(),
            text,
            evidence,
            fixes,
            times: vec![d.from],
            weight: (d.to - d.from) as f32 * lost,
        });
    }
    out
}

/// What helps when this program takes the graphics card from the game.
fn free_the_card(p: &str) -> Vec<Fix> {
    if program(p).is_some_and(|k| k.closing == Closing::Never) || p.is_empty() || p.starts_with("process ") {
        // Mostly the desktop itself, which has to be drawn as long as it can be seen.
        return vec![
            fix("Use the game's fullscreen mode, so that Windows does not have to mix it with other windows."),
            fix("Close or minimise other windows that show video or animations, also on a second screen."),
        ];
    }
    vec![fix_with(format!("Close {} while you play.", nice_name(p)), Action::Close(vec![p.into()]))]
}

fn heat_fixes() -> Vec<Fix> {
    vec![
        fix("Clean dust from the fans and filters, and give the case room to breathe."),
        fix("Set a faster fan curve for the card, for example in MSI Afterburner."),
        fix("A frame limit lowers heat at once: the card only works as much as it has to."),
    ]
}

/// Other programs that take a good part of the graphics card from a game that needs all of it.
fn guest_finding(c: &Ctx) -> Option<Finding> {
    if c.limits.share(Limit::Gpu) < 0.3 {
        return None;
    }
    let guests: Vec<(String, f32)> = c.guests().into_iter().filter(|g| g.1 > 0.02 && program(&g.0).is_none_or(|k| k.closing != Closing::Never)).take(4).collect();
    let sum: f32 = guests.iter().map(|g| g.1).sum();
    if sum < 0.1 {
        return None;
    }
    let who: Vec<String> = guests.iter().map(|g| g.0.clone()).collect();
    let own = c.gpu_busy();
    let mut text = format!("{} used {} of the card while you played, and the game got the rest.", names(&who), pct(sum));
    let could = c.stats.fps * (own + sum) / own.max(0.05);
    if own > 0.2 && could > c.stats.fps * 1.05 {
        text += &format!(" Without {} the game could reach about {could:.0} FPS instead of {:.0}.", if who.len() == 1 { "it" } else { "them" }, c.stats.fps);
    }
    let known = guests.iter().any(|g| program(&g.0).is_some_and(|k| k.kind == Kind::Capture));
    let mut fixes = vec![fix_with(format!("Close {} before you play.", names(&who)), Action::Close(who.clone()))];
    if known {
        fixes.push(fix("If you want to keep recording, choose the graphics card's own encoder (NVENC or AMF) and a lower resolution or frame rate."));
    }
    Some(Finding {
        id: "gpu-shared".into(),
        severity: if sum > 0.25 { Severity::High } else { Severity::Medium },
        area: Area::Fps,
        title: if who.len() == 1 { format!("{} takes part of your graphics card", nice_name(&who[0])) } else { "Other programs take part of your graphics card".into() },
        text,
        evidence: guests.iter().map(|g| format!("{}: {} of the card", nice_name(&g.0), pct(g.1))).collect(),
        fixes,
        times: vec![],
        weight: sum * 10.0,
    })
}

/// Things about the PC that showed while playing.
fn setup_findings(c: &Ctx) -> Vec<Finding> {
    let r = c.r;
    let n = c.play.len().max(1) as f32;
    let mut out = Vec::new();
    let mut add = |id: &str, severity: Severity, title: String, text: String, evidence: Vec<String>, fixes: Vec<Fix>, weight: f32| {
        out.push(Finding { id: id.into(), severity, area: Area::Setup, title, text, evidence, fixes, times: vec![], weight });
    };
    let card = r.game.gpu;
    let part = |f: &dyn Fn(&Second) -> bool| c.play.iter().filter(|s| f(s)).count() as f32 / n;
    let gpu = |s: &Second| card.and_then(|i| s.gpus.get(i)).cloned().unwrap_or_default();

    // The wrong graphics card.
    if let Some(used) = c.card() {
        let better = r.system.gpus.iter().filter(|g| g.name != used.name && g.discrete && !used.discrete).max_by(|a, b| a.vram_mb.total_cmp(&b.vram_mb));
        if let Some(b) = better {
            add(
                "wrong-card",
                Severity::High,
                format!("The game runs on the wrong graphics card"),
                format!("It uses {}, the simple graphics built into the processor, and leaves your {} idle.", used.name, short_card(&b.name)),
                vec![],
                vec![
                    fix_with("In Windows, open Graphics settings, add the game and choose \"High performance\".", Action::Settings("ms-settings:display-advancedgraphics".into())),
                    fix("On a desktop PC, plug the screen into the graphics card and not into the mainboard."),
                ],
                10.0,
            );
        } else if used.discrete && !used.has_display && r.system.gpus.iter().any(|g| g.has_display && !g.discrete) && r.system.displays.len() == 1 {
            add(
                "display-on-board",
                Severity::Low,
                "Your screen is not plugged into the graphics card".into(),
                "Every finished picture has to be copied to another graphics chip first, which costs some FPS and adds delay. On laptops this is often how they are built.".into(),
                vec![],
                vec![fix("On a desktop PC, move the cable from the mainboard to the graphics card.")],
                1.0,
            );
        }
    }

    // Heat and power of the graphics card.
    let hot = part(&|s| gpu(s).throttle & throttle::HEAT != 0);
    if hot > 0.05 {
        let max = c.play.iter().map(|s| gpu(s).temp_c).fold(0.0, f32::max);
        add(
            "gpu-heat",
            if hot > 0.25 { Severity::High } else { Severity::Medium },
            "Your graphics card gets too hot".into(),
            format!("It slowed itself down {} of the time to cool off.", pct(hot)),
            vec![format!("Highest temperature: {max:.0} °C"), format!("Average clock: {:.0} MHz", c.gpu(|g| g.core_mhz))],
            heat_fixes(),
            hot * 10.0,
        );
    }
    let brake = part(&|s| gpu(s).throttle & throttle::HARDWARE != 0);
    if brake > 0.03 {
        add(
            "gpu-brake",
            Severity::High,
            "The graphics card hit its emergency brake".into(),
            format!("{} of the time a protection circuit cut its speed. This usually means that it does not get enough power.", capital(&pct(brake))),
            vec![format!("Average power: {:.0} W", c.gpu(|g| g.power_w))],
            vec![
                fix("Turn the PC off and push in the power cables of the graphics card firmly. Use separate cables, not one cable with two plugs."),
                fix("If it goes on, the power supply may be too weak or worn out."),
            ],
            brake * 10.0,
        );
    }

    // The processor held back.
    let held = part(&|s| s.cpu_limit > 0.0 && s.cpu_limit < 90.0);
    if held > 0.2 {
        add(
            "cpu-held",
            Severity::Medium,
            "The processor is being held back".into(),
            format!("{} of the time Windows was told to run it below full speed. The usual reasons are heat, a weak charger or a power setting.", capital(&pct(held))),
            vec![format!("Average clock: {}", ghz(c.avg(|s| s.cpu_mhz)))],
            vec![
                fix("On a laptop, plug in the original charger and choose the maker's performance mode."),
                fix("Clean the cooler, and check the power plan in the check-up.").with(Action::Checkup),
            ],
            held * 5.0,
        );
    }

    // Graphics memory.
    let total = c.card().map_or(0.0, |g| g.vram_mb);
    let full = part(&|s| vram_full(s, card, total));
    if full > 0.2 {
        let spill = c.play.iter().map(|s| s.vram_spill_mb).fold(0.0, f32::max);
        let mut e = vec![format!("{} of {} in use on average", gb(c.gpu(|g| g.vram_used_mb)), gb(total)), format!("The game itself uses {}", gb(c.avg(|s| s.game_vram_mb)))];
        if spill > 1.0 {
            e.push(format!("Up to {} had to move to normal RAM", gb(spill)));
        }
        add(
            "vram",
            if spill > 300.0 { Severity::High } else { Severity::Medium },
            "Graphics memory is full".into(),
            format!("The card had no room left {} of the time. The game then has to fetch textures from normal RAM, which causes stutters and low FPS.", pct(full)),
            e,
            vec![
                fix("Lower texture quality by one step. This frees the most graphics memory and is barely visible."),
                fix("Close other programs that use the graphics card, such as browsers.").with(Action::Close(vec![])),
            ],
            full * 5.0,
        );
    }

    // RAM.
    let low = part(&|s| s.ram_avail_mb > 0.0 && s.ram_avail_mb < (r.system.ram_gb * 1024.0 * 0.06).clamp(700.0, 2000.0));
    let commit = part(&|s| s.commit_limit_mb > 0.0 && s.commit_mb > s.commit_limit_mb * 0.95);
    if low > 0.2 || commit > 0.2 {
        let mut e = vec![];
        if let Some(m) = lowest_ram(c) {
            e.push(format!("Only {} of {:.0} GB were free at the lowest point", gb(m), r.system.ram_gb));
        }
        for u in r.ram_users.iter().take(4) {
            e.push(format!("{}: {}", nice_name(&u.name), gb(u.ms)));
        }
        add(
            "memory",
            if r.total.trail.paging_ms > r.total.len_ms * 0.01 { Severity::High } else { Severity::Medium },
            "RAM is almost full".into(),
            "When RAM runs out, Windows moves memory to the disk, and games stutter badly.".into(),
            e,
            memory_fixes(r),
            low.max(commit) * 5.0,
        );
    }

    // The screen.
    if let Some(d) = screen(r)
        && d.max_hz > d.hz * 1.15
    {
        add(
            "refresh",
            Severity::Medium,
            format!("Your screen runs at {:.0} Hz but can do {:.0}", d.hz, d.max_hz),
            format!("You never see more than {:.0} pictures a second, however fast the game runs.", d.hz),
            vec![],
            vec![fix_with("Choose the highest refresh rate in Windows' advanced display settings.", Action::Settings("ms-settings:display-advanced".into()))],
            3.0,
        );
    }

    // How the picture reaches the screen.
    if c.stats.composed > 0.5 {
        add(
            "composed",
            Severity::Low,
            "Windows mixes the game with the desktop".into(),
            "The finished picture takes a detour through the Windows desktop before you see it. This makes controls feel slower and can cause uneven motion.".into(),
            vec![format!("It took {} until a frame was on the screen", ms(c.stats.latency_ms))],
            vec![
                fix("Use the game's fullscreen or borderless mode at the full resolution of your screen."),
                fix_with("In Windows, turn on \"Optimizations for windowed games\".", Action::Settings("ms-settings:display-advancedgraphics".into())),
            ],
            c.stats.composed,
        );
    }

    // The connection between card and board.
    if let Some(g) = c.card()
        && g.discrete
        && g.pcie_width_max >= 8
    {
        let w = c.play.iter().map(|s| gpu(s).pcie_width).max().unwrap_or(0);
        let gen_ = c.play.iter().map(|s| gpu(s).pcie_gen).max().unwrap_or(0);
        // What the link carries, counted in lanes of the third generation.
        let speed = w as f32 * 2f32.powi(gen_ as i32 - 3);
        if w > 0 && gen_ > 0 && speed <= 8.0 {
            add(
                "pcie",
                if speed <= 4.0 { Severity::Medium } else { Severity::Low },
                "The graphics card has a slow connection".into(),
                format!("It talks to the rest of the PC over {w} lanes of PCIe {gen_}, although it could use {} lanes of PCIe {}.", g.pcie_width_max, g.pcie_gen_max),
                vec![],
                vec![
                    fix("Check that the card sits firmly in the top slot of the mainboard."),
                    fix("Look in the manual of your mainboard: a second SSD in some slots takes lanes away from the card."),
                ],
                1.0,
            );
        }
    }
    out
}

fn network_findings(c: &Ctx) -> Vec<Finding> {
    let mut out = Vec::new();
    let r = c.r;
    let online = r.net.packets_per_s > 4.0;
    let pings = |f: &dyn Fn(&Second) -> f32| -> (Vec<f32>, f32) {
        let all: Vec<f32> = c.play.iter().map(|s| f(s)).filter(|p| *p > -1.5).collect();
        let lost = all.iter().filter(|p| **p < 0.0).count() as f32 / all.len().max(1) as f32;
        (all.into_iter().filter(|p| *p >= 0.0).collect(), lost)
    };
    let (router, router_lost) = pings(&|s| s.ping_router_ms);
    let (net, net_lost) = pings(&|s| s.ping_net_ms);
    let (r50, r95) = (median(&router), percentile(&router, 0.95));
    let (n50, n95) = (median(&net), percentile(&net, 0.95));
    let mut evidence = vec![];
    if router.len() > 5 {
        evidence.push(format!("To your router: {} usually, {} at bad moments{}", ms(r50), ms(r95), lost_text(router_lost)));
    }
    if net.len() > 5 {
        evidence.push(format!("To the internet: {} usually, {} at bad moments{}", ms(n50), ms(n95), lost_text(net_lost)));
    }
    let big_gaps: Vec<&NetGap> = r.net.gaps.iter().filter(|g| g.ms > 200.0).collect();
    if online && !big_gaps.is_empty() {
        let worst = big_gaps.iter().map(|g| g.ms).fold(0.0, f32::max);
        evidence.push(format!("{} no data came from the game server, for up to {}", capital(&times(big_gaps.len() as u32)), ms(worst)));
    }
    let shaky_home = router.len() > 9 && (router_lost > 0.03 || r95 > 25.0);
    // Some networks never answer such requests at all; that says nothing.
    let shaky_net = net.len() > 9 && net_lost < 0.9 && (net_lost > 0.03 || (n95 > n50 + 40.0 && n95 > 60.0));
    let times_: Vec<f64> = big_gaps.iter().map(|g| g.t).collect();
    let mut add = |id: &str, severity, title: &str, text: &str, fixes| {
        out.push(Finding {
            id: id.into(),
            severity,
            area: Area::Network,
            title: title.into(),
            text: text.into(),
            evidence: evidence.clone(),
            fixes,
            times: times_.clone(),
            weight: 1.0,
        });
    };
    let sev = if online { Severity::Medium } else { Severity::Info };
    if shaky_home {
        add(
            "net-home",
            sev,
            "The connection to your own router is shaky",
            "This lag is not about FPS: the picture stays smooth, but other players jump and your actions arrive late. The weak spot is between your PC and the router.",
            vec![fix("Use a network cable instead of Wi-Fi."), fix("If that is not possible, use the 5 GHz or 6 GHz network and move closer to the router.")],
        );
    } else if shaky_net {
        add(
            "net-line",
            sev,
            "Your internet connection is shaky",
            "This lag is not about FPS: the picture stays smooth, but other players jump and your actions arrive late. Your own router answers well, so the trouble is on the line behind it.",
            vec![
                fix("Stop downloads and streams in your home while you play."),
                fix("Restart the router. If it stays like this in the evening hours, talk to your internet provider."),
            ],
        );
    } else if online && big_gaps.len() >= 3 {
        add(
            "net-server",
            Severity::Low,
            "The game server paused several times",
            "Your own connection was fine, but the server sent nothing for a while. In the game this looks like lag although the FPS stay high.",
            vec![fix("Try another server or region. There is nothing to repair on your PC.")],
        );
    }
    out
}

fn lost_text(l: f32) -> String {
    if l > 0.005 { format!(", {} lost", pct(l)) } else { String::new() }
}

fn summary(c: &Ctx, list: &[Stutter], groups: &[Group]) -> String {
    let s = &c.stats;
    let mut t = format!("On average {:.0} FPS", s.fps);
    if s.low1 > 0.0 {
        t += &format!(", {:.0} in the slowest moments", s.low1);
    }
    t += ". ";
    if let Some(m) = c.limits.main() {
        t += &match m {
            Limit::Gpu => "The graphics card sets the pace. ".to_string(),
            Limit::Cpu | Limit::CpuAll => "The processor sets the pace. ".to_string(),
            Limit::Background => "Other programs hold the game back. ".to_string(),
            Limit::Cap => match c.limits.cap {
                Some(x) if x.kind == CapKind::Limiter => format!("A limit holds it at {:.0} FPS. ", x.fps),
                Some(x) if x.kind == CapKind::VariableRefresh => format!("It is held at {:.0} FPS, just under what your screen can show. ", x.fps),
                _ => "Your screen sets the pace. ".to_string(),
            },
            Limit::Disk => "The disk holds the game back. ".to_string(),
            Limit::Memory => "Too little RAM holds the game back. ".to_string(),
            Limit::Waiting => String::new(),
        };
    }
    let real: Vec<&Stutter> = list.iter().filter(|s| *s.cause() != Cause::AltTab).collect();
    if real.is_empty() {
        t += "There were no noticeable stutters.";
    } else {
        let n = real.len() as u32;
        t += &format!("There {} {} in {}", if n == 1 { "was" } else { "were" }, count(n, "stutter", "stutters"), span(s.seconds));
        if let Some(g) = groups.iter().find(|g| g.cause != Cause::AltTab && g.cause != Cause::Unknown) {
            let which = match (real.len(), g.count as usize) {
                (1, _) => "",
                (2, 2..) => "both of them ",
                (all, n) if n >= all => "all of them ",
                (all, n) if n * 2 > all => "most of them ",
                _ => "the worst ",
            };
            t += &format!(", {which}{}", cause_words(&g.cause));
        }
        t += ".";
    }
    t
}

/// "because shaders were built", to end a sentence with.
fn cause_words(c: &Cause) -> String {
    match c {
        Cause::Shaders => "because shaders were being built".into(),
        Cause::Garbage => "because the game cleaned up its memory".into(),
        Cause::GameWork => "from the game itself".into(),
        Cause::DriverWork => "from the graphics driver".into(),
        Cause::GpuWork => "because the picture was too heavy for the graphics card".into(),
        Cause::GpuClock => "because the graphics card had slowed down".into(),
        Cause::VramFull => "because graphics memory was full".into(),
        Cause::GpuProgram(p) | Cause::Background(p) | Cause::DiskBusy(p) | Cause::Program(p) => format!("because of {}", nice_name(p)),
        Cause::CpuFull => "because the processor was overloaded".into(),
        Cause::MemoryFull => "because RAM was full".into(),
        Cause::Loading => "while the game was loading data".into(),
        Cause::Driver(d) => {
            let (part, _) = driver(d);
            format!("because of {}", if part == "a driver" { format!("the driver {d}") } else { part.to_string() })
        }
        Cause::Overlay(o) => format!("because of {}", the(o)),
        Cause::AntiCheat(o) => format!("because of {o}"),
        Cause::Refresh => "because frames just missed the screen's refresh".into(),
        Cause::Screen => "because Windows showed finished pictures late".into(),
        Cause::Pause => "because the game paused itself".into(),
        Cause::AltTab => "from switching windows".into(),
        Cause::Unknown => "without a clear cause".into(),
    }
}

/// Short name of a cause, for chart labels.
pub fn cause_label(c: &Cause) -> String {
    match c {
        Cause::Shaders => "Shaders".into(),
        Cause::Garbage => "Memory clean-up".into(),
        Cause::GameWork => "The game itself".into(),
        Cause::DriverWork => "Graphics driver".into(),
        Cause::GpuWork => "Heavy picture".into(),
        Cause::GpuClock => "Graphics card slowed down".into(),
        Cause::VramFull => "Graphics memory full".into(),
        Cause::GpuProgram(p) | Cause::Background(p) | Cause::Program(p) => nice_name(p),
        Cause::DiskBusy(p) => format!("{} (disk)", nice_name(p)),
        Cause::CpuFull => "Processor overloaded".into(),
        Cause::MemoryFull => "RAM full".into(),
        Cause::Loading => "Loading data".into(),
        Cause::Driver(d) => d.clone(),
        Cause::Overlay(o) | Cause::AntiCheat(o) => o.clone(),
        Cause::Refresh => "Missed refresh".into(),
        Cause::Screen => "Shown late".into(),
        Cause::Pause => "Game paused itself".into(),
        Cause::AltTab => "Switched windows".into(),
        Cause::Unknown => "Unclear".into(),
    }
}

pub fn diagnose(r: &Recording) -> Report {
    for (exe, name) in &r.names {
        learn(exe, name);
    }
    let counts = seconds_in_game(r);
    let frames = frames_in_game(r, &counts);
    let stats = Stats::of(&frames);
    let limits = limits(r, &counts);
    let play = r.timeline.iter().zip(&counts).filter(|(_, c)| **c).map(|(s, _)| s).collect();
    let c = Ctx { r, stats, limits, hz: screen_hz(r), play };
    let in_play = |t: f64| {
        let i = r.timeline.partition_point(|s| s.t < t);
        counts.get(i).or(counts.last()).copied().unwrap_or(true)
    };
    let list = stutters(r, in_play);
    let groups = groups(&list);
    let drops = drops(r, &c.limits);

    let mut findings: Vec<Finding> = Vec::new();
    findings.extend(fps_finding(&c));
    findings.extend(guest_finding(&c));
    findings.extend(groups.iter().take(6).map(|g| stutter_finding(&c, g, &list)));
    findings.extend(drop_findings(&c, &drops));
    findings.extend(setup_findings(&c));
    findings.extend(network_findings(&c));
    // The same trouble can show in several places; keep the most serious mention.
    findings.sort_by(|a, b| b.severity.cmp(&a.severity).then(b.weight.total_cmp(&a.weight)));
    let mut seen: Vec<String> = Vec::new();
    findings.retain(|f| {
        let new = !seen.contains(&f.id);
        seen.push(f.id.clone());
        new
    });

    let mut notes = Vec::new();
    if c.stats.frames == 0 {
        notes.push("No frames of this game were seen. Was it paused, minimised, or already closed?".into());
    } else {
        if c.stats.seconds < 20.0 {
            notes.push("This recording is short. For a dependable answer, play for at least a minute in a place where it lags.".into());
        }
        if c.stats.fps > 0.0 && c.stats.fps < 5.0 {
            notes.push("Hardly any frames came in, so the figures below are rough.".into());
        }
    }
    if r.lost > 0 {
        notes.push("The PC was so busy that some measurements got lost. The causes may be less exact than usual.".into());
    }
    let away = counts.iter().filter(|c| !**c).count();
    if away > 2 {
        notes.push(format!("{away} seconds were left out because the game was not in front."));
    }
    if r.own_cpu > 3.0 {
        notes.push(format!("Frame Doctor itself used {:.0}% of the processor while recording.", r.own_cpu));
    }

    let top = findings.first();
    let (headline, severity) = match top {
        _ if c.stats.frames == 0 => ("Nothing to measure".to_string(), Severity::Info),
        Some(f) if f.severity >= Severity::Low => (f.title.clone(), f.severity),
        _ => (if list.is_empty() { "The game runs smoothly" } else { "The game runs well" }.to_string(), Severity::Good),
    };
    let summary = if c.stats.frames == 0 { String::new() } else { summary(&c, &list, &groups) };
    let mut away: Vec<(f64, f64)> = Vec::new();
    for (i, s) in r.timeline.iter().enumerate().filter(|(i, _)| !counts[*i]) {
        let from = if i == 0 { 0.0 } else { r.timeline[i - 1].t };
        // The last one also stands for the rest of a second behind it.
        let to = if i + 1 == r.timeline.len() { r.seconds.max(s.t) } else { s.t };
        match away.last_mut() {
            Some(l) if l.1 == from => l.1 = to,
            _ => away.push((from, to)),
        }
    }
    Report { headline, summary, severity, limits: c.limits, stats: c.stats, stutters: list, groups, drops, findings, notes, away }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::tests::second;

    fn base(fps: f32, hz: f32, set: impl Fn(&mut Breakdown)) -> Recording {
        let mut r = Recording { seconds: 60.0, ..Default::default() };
        r.system.threads = 16;
        r.system.ram_gb = 32.0;
        r.system.cpu = "AMD Ryzen 7 9800X3D 8-Core Processor".into();
        r.system.displays.push(DisplayInfo { hz, max_hz: hz, primary: true, ..Default::default() });
        r.system.gpus.push(GpuInfo { name: "NVIDIA GeForce RTX 5080".into(), vendor: "NVIDIA".into(), vram_mb: 16_000.0, discrete: true, has_display: true, ..Default::default() });
        r.game.gpu = Some(0);
        r.game.exe = "game.exe".into();
        let (mut t, mut i) = (0.0f64, 0u32);
        while t < 60.0 {
            let ms = 1000.0 / fps * (1.0 + (((i * 7919) % 101) as f32 / 50.0 - 1.0) * 0.06);
            t += ms as f64 / 1000.0;
            r.frames.push(Frame { t, ms, mode: PresentMode::IndependentFlip, gpu_ms: 5.0, ..Default::default() });
            i += 1;
        }
        r.timeline = (1..=60)
            .map(|s| {
                let mut x = second(s as f64, &set);
                x.gpus = vec![GpuSample { load: 97.0, core_mhz: 2700.0, temp_c: 65.0, power_w: 300.0, vram_used_mb: 9000.0, pcie_gen: 4, pcie_width: 16, ..Default::default() }];
                x.ram_avail_mb = 12_000.0;
                x.ram_used_mb = 20_000.0;
                x.cpu_mhz = 5000.0;
                (x.ping_router_ms, x.ping_net_ms) = (1.0, 12.0);
                x
            })
            .collect();
        for s in &r.timeline {
            r.total.add(&s.b);
        }
        r
    }

    fn card(b: &mut Breakdown) {
        b.gpu_ms = 985.0;
        b.top_thread_ms = 500.0;
        b.trail.gpu_ms = 970.0;
        b.trail.run_ms = 30.0;
    }

    #[test]
    fn smooth_and_limited_by_the_card() {
        let r = diagnose(&base(130.0, 144.0, card));
        assert_eq!(r.severity, Severity::Good, "{:#?}", r.findings);
        assert_eq!(r.headline, "The game runs smoothly");
        assert!(r.summary.contains("no noticeable stutters"), "{}", r.summary);
        assert_eq!(r.findings[0].id, "limit-gpu");
        let r = diagnose(&base(35.0, 144.0, card));
        assert_eq!((r.severity, r.headline.as_str()), (Severity::High, "Your graphics card is the limit"));
    }

    #[test]
    fn nobody_is_told_to_close_a_part_of_windows() {
        for p in ["dwm.exe", "System", "csrss.exe", "explorer.exe", "vgc.exe", "process 1234", ""] {
            assert!(free_the_card(p).iter().all(|f| f.action.is_none() && !f.text.contains("Close Windows")), "{p}");
        }
        assert_eq!(free_the_card("chrome.exe")[0].action, Some(Action::Close(vec!["chrome.exe".into()])));
    }

    #[test]
    fn stutters_come_first_when_they_are_bad() {
        let mut r = base(130.0, 144.0, card);
        r.normal = vec![Breakdown { len_ms: 7.7, trail: Trail { len_ms: 7.7, gpu_ms: 7.7, ..Default::default() }, ..Default::default() }; 3];
        for i in 0..12 {
            let mut b = Breakdown { len_ms: 120.0, shader_ms: 100.0, shader_misses: 3, ..Default::default() };
            b.trail = Trail { len_ms: 120.0, run_ms: 112.0, gpu_ms: 8.0, ..Default::default() };
            b.trail.modules = vec![Share { name: "nvgpucomp64.dll".into(), ms: 100.0 }];
            r.spikes.push(Spike { t: 3.0 + i as f64 * 4.7 + (i % 3) as f64, ms: 120.0, normal_ms: 7.7, b, ..Default::default() });
        }
        let d = diagnose(&r);
        assert_eq!(d.headline, "Stutters from shaders being built");
        assert_eq!(d.severity, Severity::High);
        assert!(d.findings[0].evidence.iter().any(|e| e.contains("36 shaders")), "{:?}", d.findings[0].evidence);
        assert!(d.summary.contains("12 stutters"), "{}", d.summary);
        // Every sentence a player can read must be finished.
        for f in &d.findings {
            assert!(f.text.ends_with('.') && !f.text.contains("  "), "{}", f.text);
            assert!(!f.title.ends_with('.'), "{}", f.title);
            assert!(f.fixes.iter().all(|x| x.text.ends_with('.')), "{:?}", f.fixes);
        }
    }

    #[test]
    fn a_guest_on_the_graphics_card() {
        let mut r = base(60.0, 144.0, card);
        for s in &mut r.timeline {
            let others = vec![Share { name: "dwm.exe".into(), ms: 40.0 }, Share { name: "obs64.exe".into(), ms: 400.0 }];
            s.card = Some(CardUse { len_ms: 1000.0, game_ms: 550.0, others, ..Default::default() });
        }
        let d = diagnose(&r);
        let f = d.findings.iter().find(|f| f.id == "gpu-shared").expect("the guest is named");
        assert!(f.title.contains("OBS") && f.text.contains("40%") && f.text.contains("about 104 FPS"), "{} | {}", f.title, f.text);
        assert_eq!(d.headline, f.title);
        // The Windows desktop is always there and cannot be closed.
        for s in &mut r.timeline {
            s.card.as_mut().unwrap().others.pop();
        }
        assert!(!diagnose(&r).findings.iter().any(|f| f.id == "gpu-shared"));
    }

    #[test]
    fn one_short_hitch_is_no_alarm() {
        let mut r = base(130.0, 144.0, card);
        r.normal = vec![Breakdown { len_ms: 7.7, trail: Trail { len_ms: 7.7, gpu_ms: 7.7, ..Default::default() }, ..Default::default() }; 3];
        let mut b = Breakdown { len_ms: 60.0, gpu_ms: 59.0, ..Default::default() };
        b.trail = Trail { len_ms: 60.0, gpu_ms: 60.0, ..Default::default() };
        r.spikes.push(Spike { t: 30.0, ms: 60.0, normal_ms: 7.7, b, ..Default::default() });
        let d = diagnose(&r);
        assert_eq!((d.stutters.len(), d.headline.as_str(), d.severity), (1, "The game runs well", Severity::Good), "{:?}", d.findings);
    }

    #[test]
    fn a_crowded_processor_is_mentioned() {
        let mut r = base(70.0, 144.0, |b| {
            b.gpu_ms = 400.0;
            b.game_cpu_ms = 1500.0;
            b.other_cpu_ms = 8000.0;
            b.top_thread_ms = 990.0;
            b.others = vec![Share { name: "chrome.exe".into(), ms: 8000.0 }];
            b.trail.run_ms = 980.0;
        });
        r.system.threads = 16;
        let d = diagnose(&r);
        let f = d.findings.iter().find(|f| f.id == "limit-cpu").expect("the processor is the limit");
        assert!(f.text.contains("50% of the processor"), "{}", f.text);
        assert!(matches!(&f.fixes[0].action, Some(Action::Close(p)) if p == &["chrome.exe"]), "{:?}", f.fixes);
    }

    #[test]
    fn setup_problems_are_reported() {
        let mut r = base(60.0, 60.0, card);
        r.system.displays[0].max_hz = 144.0;
        for s in &mut r.timeline {
            s.gpus[0].throttle = throttle::HEAT;
            s.gpus[0].temp_c = 91.0;
            s.ram_avail_mb = 500.0;
        }
        r.ram_users = vec![Share { name: "chrome.exe".into(), ms: 5000.0 }];
        let d = diagnose(&r);
        let ids: Vec<&str> = d.findings.iter().map(|f| f.id.as_str()).collect();
        for want in ["refresh", "gpu-heat", "memory"] {
            assert!(ids.contains(&want), "{want} missing in {ids:?}");
        }
        assert_eq!(d.findings[0].id, "gpu-heat");
    }

    #[test]
    fn the_wrong_card_is_noticed() {
        let mut r = base(25.0, 144.0, card);
        r.system.gpus.push(GpuInfo { name: "AMD Radeon(TM) Graphics".into(), vram_mb: 512.0, ..Default::default() });
        r.game.gpu = Some(1);
        let d = diagnose(&r);
        assert_eq!(d.headline, "The game runs on the wrong graphics card");
    }

    #[test]
    fn shaky_network() {
        let mut r = base(130.0, 144.0, card);
        r.net.packets_per_s = 60.0;
        for (i, s) in r.timeline.iter_mut().enumerate() {
            s.ping_router_ms = if i % 7 == 0 { -1.0 } else { 3.0 };
        }
        let d = diagnose(&r);
        assert!(d.findings.iter().any(|f| f.id == "net-home" && f.severity == Severity::Medium), "{:?}", d.findings);
    }

    #[test]
    fn nothing_recorded() {
        let d = diagnose(&Recording::default());
        assert_eq!(d.headline, "Nothing to measure");
        assert!(!d.notes.is_empty());
    }

    #[test]
    fn short_names() {
        assert_eq!(short_card("NVIDIA GeForce RTX 5080"), "RTX 5080");
        assert_eq!(short_cpu("AMD Ryzen 7 9800X3D 8-Core Processor"), "AMD Ryzen 7 9800X3D");
        assert_eq!(short_cpu("Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz"), "Intel Core i7-9700K");
    }
}
