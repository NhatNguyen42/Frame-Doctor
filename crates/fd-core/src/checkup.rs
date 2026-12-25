//! The check-up: what about this PC and its settings holds games back, without a game running.

use serde::{Deserialize, Serialize};

use crate::model::{Share, SystemInfo};
use crate::programs::{Closing, nice_name, program};
use crate::report::{Action, Fix, Setting, short_card};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Plan {
    Saver,
    #[default]
    Balanced,
    High,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Power {
    pub name: String,
    pub plan: Plan,
    /// Highest speed the plan allows, in percent.
    pub max_state: u32,
    /// Windows' own slider: "best power efficiency" is on.
    pub efficiency_mode: bool,
    pub on_battery: bool,
    pub battery_saver: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DriveFact {
    /// `C:`
    pub letter: String,
    pub total_gb: f32,
    pub free_gb: f32,
    pub hdd: bool,
    pub system: bool,
}

/// A physical disk and its health.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskFact {
    pub name: String,
    pub letters: Vec<String>,
    pub temp_c: Option<f32>,
    /// How much of its planned life is used, in percent.
    pub worn: Option<f32>,
    /// It says itself that it is failing.
    pub failing: bool,
    /// It hangs on a SATA cable instead of sitting in a slot.
    pub cable: bool,
}

impl DiskFact {
    /// `Samsung SSD 990 PRO 2TB (C:, D:)`
    pub fn label(&self) -> String {
        if self.letters.is_empty() { self.name.clone() } else { format!("{} ({})", self.name, self.letters.join(", ")) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Startup {
    pub name: String,
    pub exe: String,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Trouble {
    #[default]
    SuddenStop,
    DisplayReset,
    HardwareError,
    DiskError,
    ProcessorHeldBack,
    /// Several disks vanished in the same moment, which happens when their power goes away.
    PowerDip,
}

/// What a Windows stop code usually points to: for a sentence, and for a list.
fn stop_reason(code: u32) -> (&'static str, &'static str) {
    match code {
        0x113 | 0x116 | 0x117 | 0x119 | 0x141 | 0x142 | 0x10e => ("in the graphics driver", "In the graphics driver"),
        0x1a | 0x4e | 0x12b | 0x50 | 0x139 | 0x109 => ("because of broken data in memory", "Broken data in memory"),
        0x124 => ("because the processor reported a hardware error", "Hardware error of the processor"),
        0x154 | 0x7a | 0x77 | 0xef | 0xf4 | 0x24 => {
            ("because Windows could not read its own data from memory or disk", "Windows could not read its own data from memory or disk")
        }
        _ => ("in a driver or in Windows itself", "In a driver or in Windows itself"),
    }
}

/// One entry of the Windows log from the last 30 days.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub kind: Trouble,
    /// Unix time. A sudden stop is only written down afterwards, so for a stop this is the moment
    /// Windows started again.
    pub at: i64,
    /// A stop: Windows' stop code, 0 = it left none. The graphics driver: 1 = it had to restart.
    /// Disks and hardware: the number of the entry.
    pub code: u32,
    /// The disk it is about, as `DiskFact::label` writes it. Empty if that is unknown.
    pub disk: String,
    /// The last sign of life before a stop, Unix time. 0 = unknown.
    pub alive: i64,
    /// `alive` is the moment of the stop itself: the crash file or the power button tells.
    pub exact: bool,
    /// Someone held the power button.
    pub button: bool,
    /// The PC was falling asleep or waking up.
    pub sleep: bool,
}

/// A program running in the background right now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Busy {
    pub exe: String,
    /// Percent of the whole processor.
    pub cpu: f32,
    pub ram_mb: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub system: SystemInfo,
    pub power: Power,
    pub game_mode: bool,
    pub background_recording: bool,
    /// Hardware-accelerated GPU scheduling. None where the card does not offer it.
    pub gpu_scheduling: Option<bool>,
    pub memory_integrity: Option<bool>,
    pub pagefile_mb: f32,
    pub ram_avail_mb: f32,
    pub uptime_hours: f32,
    pub restart_waiting: bool,
    pub drives: Vec<DriveFact>,
    pub disks: Vec<DiskFact>,
    pub startup: Vec<Startup>,
    pub busy: Vec<Busy>,
    pub cpu_load: f32,
    pub log: Vec<LogEntry>,
    /// Ticks per second of Windows' precise clock. Shows whether someone switched it to a slow one.
    pub clock_hz: i64,
    pub wifi: Option<bool>,
    /// Unix time of the check.
    pub now: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Status {
    Good,
    /// Works, but could be a little better.
    Tip,
    Warn,
    Bad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Group {
    Windows,
    Hardware,
    Background,
    Health,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Windows => "Windows settings",
            Group::Hardware => "Hardware",
            Group::Background => "Background programs",
            Group::Health => "Health",
        }
    }
}

/// When something happened, as a small table.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Times {
    pub head: Vec<String>,
    /// Newest first.
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub group: Group,
    pub status: Status,
    pub title: String,
    pub text: String,
    pub times: Times,
    pub fixes: Vec<Fix>,
}

/// Turns a Unix time into the day and the time of day where the player lives, like `Dec 25` and `2:17 PM`.
pub type Clock<'a> = &'a dyn Fn(i64) -> (String, String);

fn tip(text: impl Into<String>) -> Fix {
    Fix { text: text.into(), action: None }
}
fn doit(text: impl Into<String>, a: Action) -> Fix {
    Fix { text: text.into(), action: Some(a) }
}

/// Days since 1970 for a date like 2026-12-25.
fn days(date: &str) -> Option<i64> {
    let mut p = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    // Counts years from March, so that the leap day comes last.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

/// Things that happen within this many seconds belong together.
const NEAR: i64 = 120;

/// Splits entries into events: whatever follows within two minutes is part of the same one.
/// The newest event comes first, and so does the newest entry in each.
fn events<'a>(entries: impl Iterator<Item = &'a LogEntry>) -> Vec<Vec<&'a LogEntry>> {
    let mut v: Vec<&LogEntry> = entries.collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.at));
    let mut out: Vec<Vec<&LogEntry>> = Vec::new();
    for e in v {
        match out.last_mut() {
            Some(g) if g[g.len() - 1].at - e.at <= NEAR => g.push(e),
            _ => out.push(vec![e]),
        }
    }
    out
}

/// Why the PC stopped: for a sentence, and for a list.
fn why(e: &LogEntry, log: &[LogEntry]) -> (&'static str, String) {
    if e.code != 0 {
        let (said, listed) = stop_reason(e.code);
        return (said, format!("{listed} (0x{:X})", e.code));
    }
    let alive = if e.alive == 0 { e.at } else { e.alive };
    let just_before = |k: Trouble| log.iter().any(|x| x.kind == k && x.at < e.at && x.at >= alive - NEAR);
    let (said, listed) = if e.button {
        ("with the power button, probably because it was frozen", "Switched off with the power button, so it was probably frozen")
    } else if e.sleep {
        ("on the way to sleep or back", "On the way to sleep or back")
    } else if just_before(Trouble::PowerDip) {
        ("because the power went away", "The power went away: several disks lost it first")
    } else if just_before(Trouble::DisplayReset) {
        ("right after an error of the graphics driver", "No trace, but right after an error of the graphics driver")
    } else {
        ("without a trace, as in a power cut, a freeze or a push on the reset button", "No trace: a power cut, a freeze or the reset button")
    };
    (said, listed.into())
}

/// The maker's program that tests a disk and updates its firmware.
fn disk_tool(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    if n.contains("samsung") {
        "Samsung Magician"
    } else if n.contains("crucial") || n.strip_prefix("ct").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit())) {
        "Crucial Storage Executive"
    } else if n.contains("kingston") {
        "Kingston SSD Manager"
    } else {
        "the tool of its maker"
    }
}

/// What a disk entry says, the most serious one first.
fn disk_words(codes: &[u32]) -> &'static str {
    let has = |c: u32| codes.contains(&c);
    if has(52) {
        "Says that it will fail soon"
    } else if has(7) {
        "A damaged spot could not be read"
    } else if has(129) {
        "Did not answer and was reset"
    } else if has(11) {
        "Fault in the connection"
    } else {
        "Answered too late, Windows had to ask again"
    }
}

/// `C:`, `C: and D:`, `C:, D: and E:`
fn join(v: &[String]) -> String {
    match v {
        [] => String::new(),
        [a] => a.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn times(n: u32) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}

/// How well a card is connected, counted in lanes of the third PCIe generation.
pub fn lanes(width: u8, generation: u8) -> f32 {
    width as f32 * 2f32.powi(generation as i32 - 3)
}

pub fn judge(f: &Facts, clock: Clock) -> Vec<Check> {
    let mut out: Vec<Check> = Vec::new();
    let mut add = |id: &str, group: Group, status: Status, title: String, text: String, fixes: Vec<Fix>| {
        out.push(Check { id: id.into(), group, status, title, text, times: Times::default(), fixes });
    };
    // Tables for findings, by their id.
    let mut tables: Vec<(&str, Times)> = Vec::new();
    let table = |head: &[&str], rows: Vec<Vec<String>>| Times { head: head.iter().map(|h| h.to_string()).collect(), rows };
    use Group::*;
    use Status::*;
    let y = &f.system;

    // Windows settings.
    let p = &f.power;
    if p.on_battery {
        add(
            "battery",
            Windows,
            Bad,
            "The laptop runs on its battery".into(),
            "Without the charger, laptops cut the speed of the processor and the graphics card, often by half.".into(),
            vec![tip("Plug in the original charger before you play.")],
        );
    }
    if p.max_state > 0 && p.max_state < 100 {
        add(
            "power",
            Windows,
            Bad,
            format!("Windows limits your processor to {}%", p.max_state),
            format!("The power plan \"{}\" does not let it run at full speed.", p.name),
            vec![doit("Allow full speed in this power plan.", Action::Set(Setting::FullSpeed))],
        );
    } else if p.plan == Plan::Saver || p.battery_saver {
        add(
            "power",
            Windows,
            Bad,
            "Windows is saving power".into(),
            format!("The power plan \"{}\" keeps the processor slow. That costs a lot of FPS.", p.name),
            vec![doit("Switch to the balanced plan.", Action::Set(Setting::BalancedPlan))],
        );
    } else if p.efficiency_mode {
        add(
            "power",
            Windows,
            Warn,
            "Windows is set to \"Best power efficiency\"".into(),
            "This makes the processor speed up later and less.".into(),
            vec![doit("Choose \"Balanced\" or \"Best performance\" as the power mode.", Action::Settings("ms-settings:powersleep".into()))],
        );
    } else {
        add(
            "power",
            Windows,
            Good,
            format!("Power plan: {}", p.name),
            if p.plan == Plan::High {
                "The processor stays at high speed all the time.".into()
            } else {
                "Good for games. On the preparation page you can switch to high performance just for the time you play.".into()
            },
            vec![],
        );
    }
    if f.game_mode {
        add("game-mode", Windows, Good, "Game Mode is on".into(), "Windows holds back updates and other work while you play.".into(), vec![]);
    } else {
        add(
            "game-mode",
            Windows,
            Tip,
            "Game Mode is off".into(),
            "With it, Windows holds back updates and other work while you play.".into(),
            vec![doit("Turn Game Mode on.", Action::Set(Setting::GameMode))],
        );
    }
    if f.background_recording {
        add(
            "recording",
            Windows,
            Warn,
            "Windows records your games all the time".into(),
            "The Xbox Game Bar keeps the last minutes of play in case you want to save them. That costs FPS and keeps the disk busy.".into(),
            vec![doit("Turn background recording off.", Action::Set(Setting::BackgroundRecording))],
        );
    } else {
        add("recording", Windows, Good, "No recording in the background".into(), "Windows does not record your games on its own.".into(), vec![]);
    }
    match f.gpu_scheduling {
        Some(true) => add("hags", Windows, Good, "GPU scheduling by the card is on".into(), "The graphics card manages its own work. DLSS Frame Generation needs this.".into(), vec![]),
        Some(false) => add(
            "hags",
            Windows,
            Tip,
            "GPU scheduling by the card is off".into(),
            "DLSS Frame Generation needs \"Hardware-accelerated GPU scheduling\". In other games it makes little difference.".into(),
            vec![doit("Turn it on in the graphics settings and restart the PC.", Action::Settings("ms-settings:display-advancedgraphics".into()))],
        ),
        None => {}
    }
    if f.memory_integrity == Some(true) {
        add(
            "integrity",
            Windows,
            Good,
            "Memory integrity is on".into(),
            "It protects Windows against malicious drivers and costs a few percent in games held back by the processor. Leave it on: some games with anti-cheat ask for it.".into(),
            vec![],
        );
    }
    if f.clock_hz == 14_318_180 || f.clock_hz == 3_579_545 {
        add(
            "clock",
            Windows,
            Warn,
            "Windows uses a slow clock".into(),
            "An old tuning tip switches Windows to the clock on the mainboard. Games ask for the time very often, and this one answers slowly.".into(),
            vec![tip("Open a terminal as administrator, run \"bcdedit /deletevalue useplatformclock\" and restart the PC.")],
        );
    }
    if f.restart_waiting {
        add(
            "restart",
            Windows,
            Tip,
            "Windows wants to restart".into(),
            "Updates are waiting to be finished. Until then, Windows may work on them in the background.".into(),
            vec![tip("Restart the PC before your next game.")],
        );
    } else if f.uptime_hours > 24.0 * 7.0 {
        add(
            "restart",
            Windows,
            Tip,
            format!("The PC has been running for {:.0} days", f.uptime_hours / 24.0),
            "A restart clears out programs and drivers that have become slow over time.".into(),
            vec![tip("Choose \"Restart\". Shutting down and turning on again does not do the same on most PCs.")],
        );
    }

    // Screens.
    for d in &y.displays {
        let name = if d.name.is_empty() { "Your screen".to_string() } else { format!("Your screen {}", d.name) };
        if d.max_hz > d.hz * 1.15 {
            add(
                "refresh",
                Hardware,
                Warn,
                format!("{name} runs at {:.0} Hz but can do {:.0}", d.hz, d.max_hz),
                format!("You see at most {:.0} pictures a second, however fast the game is.", d.hz),
                vec![doit("Choose the highest rate in the advanced display settings.", Action::Settings("ms-settings:display-advanced".into()))],
            );
        } else {
            add(
                "refresh",
                Hardware,
                Good,
                format!("{name} runs at its full {:.0} Hz", d.hz),
                format!("{} by {} pixels.", d.width, d.height),
                vec![],
            );
        }
        let strong = y.gpus.iter().filter(|g| g.discrete).max_by(|a, b| a.vram_mb.total_cmp(&b.vram_mb));
        if let Some(g) = strong
            && !d.gpu.is_empty()
            && y.gpus.iter().any(|x| x.name == d.gpu && !x.discrete)
            && !y.laptop
        {
            add(
                "wrong-plug",
                Hardware,
                Bad,
                format!("{name} is plugged into the mainboard"),
                format!("It should be connected to your {}. The way over the mainboard costs FPS, and some games may not use the card at all.", short_card(&g.name)),
                vec![tip("Move the screen's cable to one of the ports on the graphics card, further down on the back of the PC.")],
            );
        }
    }

    // Memory.
    let sticks = if y.ram_sticks > 0 { format!(", {} stick{}", y.ram_sticks, if y.ram_sticks == 1 { "" } else { "s" }) } else { String::new() };
    let ram = format!("{:.0} GB {}{}{sticks}", y.ram_gb, y.ram_type, if y.ram_mhz > 0.0 { format!("-{:.0}", y.ram_mhz) } else { String::new() });
    let unstable = f.log.iter().filter(|l| l.kind == Trouble::SuddenStop).count() > 2;
    let mut fine = true;
    if y.ram_rated_mhz > 0.0 && y.ram_mhz > 0.0 && y.ram_mhz < y.ram_rated_mhz * 0.95 {
        fine = false;
        let title = format!("Your RAM runs at {:.0} but is made for {:.0}", y.ram_mhz, y.ram_rated_mhz);
        if unstable {
            // Faster RAM is the last thing a PC needs that stops all by itself.
            let text = "Full speed would help a little in games held back by the processor. But your PC stops without warning at times, and faster RAM can make that worse.";
            add("ram-speed", Hardware, Tip, title, text.into(), vec![tip("Leave the RAM as it is until the PC runs without stops.")]);
        } else {
            add(
                "ram-speed",
                Hardware,
                Warn,
                title,
                "Faster RAM helps most in games held back by the processor, often by 5 to 15%.".into(),
                vec![tip("Turn on EXPO (AMD) or XMP (Intel) in the BIOS. If the PC becomes unstable, turn it off again.")],
            );
        }
    }
    if y.ram_sticks == 1 || y.ram_channels == 1 {
        fine = false;
        let one = y.ram_sticks == 1;
        add(
            "ram-channel",
            Hardware,
            Warn,
            if one { "There is only one RAM stick" } else { "Both RAM sticks share one channel" }.into(),
            "The processor can talk to two at the same time. With one it gets data at half the speed, which can cost 10 to 30% in games.".into(),
            vec![tip(if one { "Add a second stick of the same kind." } else { "Move the sticks to the second and fourth slot, counted from the processor. Your mainboard's manual shows which slots belong together." })],
        );
    }
    if y.ram_gb > 0.0 && y.ram_gb < 15.0 {
        fine = false;
        add(
            "ram-size",
            Hardware,
            Warn,
            format!("Only {:.0} GB of RAM", y.ram_gb),
            "Many current games need 16 GB. When RAM runs out, games stutter badly.".into(),
            vec![tip("Close other programs before you play. More RAM is one of the cheapest upgrades.")],
        );
    }
    if fine {
        add("ram", Hardware, Good, format!("RAM: {ram}"), "Size, speed and slots are fine.".into(), vec![]);
    }
    if f.pagefile_mb < 100.0 && y.ram_gb > 0.0 && y.ram_gb < 60.0 {
        add(
            "pagefile",
            Windows,
            Warn,
            "Windows has no page file".into(),
            "Games reserve far more memory than they use. Without a page file they can crash or stutter even though RAM is free.".into(),
            vec![tip("In Windows' advanced system settings, under Performance and Virtual memory, let Windows manage the page file.")],
        );
    }

    // Graphics cards.
    for g in y.gpus.iter().filter(|g| g.discrete && (g.has_display || y.gpus.len() == 1)) {
        let name = short_card(&g.name);
        if g.resizable_bar == Some(false) {
            add(
                "rebar",
                Hardware,
                Tip,
                "Resizable BAR is off".into(),
                format!("With it, the processor can reach all of the {name}'s memory at once. That gives a few percent more FPS in many games."),
                vec![tip("Turn on \"Above 4G Decoding\" and \"Resizable BAR\" (or \"Smart Access Memory\") in the BIOS.")],
            );
        }
        if g.pcie_width_now > 0 && g.pcie_width_max >= 8 {
            let speed = lanes(g.pcie_width_now, g.pcie_gen_max);
            if g.pcie_width_now < g.pcie_width_max && speed < 16.0 {
                add(
                    "pcie",
                    Hardware,
                    if speed <= 4.0 { Bad } else { Warn },
                    format!("The {name} is connected with {} of {} lanes", g.pcie_width_now, g.pcie_width_max),
                    "The card exchanges data with the rest of the PC more slowly than it could.".into(),
                    vec![
                        tip("Check that the card sits firmly in the top slot of the mainboard."),
                        tip("On some mainboards an SSD in a certain slot takes lanes away from the card. The manual shows which one."),
                    ],
                );
            } else {
                add(
                    "pcie",
                    Hardware,
                    Good,
                    format!("The {name} is well connected"),
                    format!("{} lanes of PCIe {}. That is plenty.", g.pcie_width_now, g.pcie_gen_max),
                    vec![],
                );
            }
        }
        if let Some(d) = days(&g.driver_date) {
            let age = f.now / 86_400 - d;
            let text = format!("Version {} from {}.", g.driver, g.driver_date);
            if age > 240 {
                add(
                    "driver",
                    Hardware,
                    Tip,
                    format!("The {name}'s driver is {} months old", age / 30),
                    format!("{text} Newer ones bring fixes and better speed for new games."),
                    vec![tip(match g.vendor.as_str() {
                        "NVIDIA" => "Get the latest driver from the NVIDIA app or nvidia.com.",
                        "AMD" => "Get the latest driver from AMD Software or amd.com.",
                        _ => "Get the latest driver from the maker's website.",
                    })],
                );
            } else {
                add("driver", Hardware, Good, format!("The {name}'s driver is up to date"), text, vec![]);
            }
        }
    }

    // Disks.
    for d in &f.drives {
        let share = d.free_gb / d.total_gb.max(1.0);
        if d.system && d.free_gb < 15.0 {
            add(
                "space",
                Health,
                if d.free_gb < 5.0 { Bad } else { Warn },
                format!("Drive {} is almost full", d.letter),
                format!("{:.0} of {:.0} GB are free. Windows needs room there for updates, shader caches and the page file.", d.free_gb, d.total_gb),
                vec![doit("Delete files you no longer need, or let Windows clean up.", Action::Settings("ms-settings:storagesense".into()))],
            );
        } else if share < if d.system { 0.05 } else { 0.03 } {
            add(
                "space",
                Health,
                Tip,
                format!("Drive {} is getting full", d.letter),
                format!("{:.0} of {:.0} GB are free. SSDs become slow when they are full.", d.free_gb, d.total_gb),
                vec![tip("Move or delete some files.")],
            );
        }
        if d.hdd {
            add(
                "hdd",
                Hardware,
                Tip,
                format!("Drive {} is a hard disk", d.letter),
                "Fine for films and backups. Games installed there load slowly and can stutter in open worlds.".into(),
                vec![tip("Keep the games you play on an SSD.")],
            );
        }
    }
    let mut sick = false;
    for d in &f.disks {
        if d.failing {
            sick = true;
            add(
                "disk-health",
                Health,
                Bad,
                format!("The disk {} says it is failing", d.label()),
                "Its own health check reports a serious problem.".into(),
                vec![tip("Copy your important files somewhere else today, then replace the disk.")],
            );
        } else if d.worn.is_some_and(|w| w >= 90.0) {
            sick = true;
            add(
                "disk-health",
                Health,
                Warn,
                format!("The SSD {} is worn", d.label()),
                format!("It has used {:.0}% of the life its maker planned for.", d.worn.unwrap_or(0.0)),
                vec![tip("It may go on for a long time, but keep a backup and plan to replace it.")],
            );
        }
        if d.temp_c.is_some_and(|t| t >= 75.0) {
            sick = true;
            add(
                "disk-heat",
                Health,
                Warn,
                format!("The SSD {} is hot", d.label()),
                format!("It is at {:.0} °C. Above about 80 °C SSDs slow down, and games stutter while loading.", d.temp_c.unwrap_or(0.0)),
                vec![tip("Put a heat sink on it, or let more air reach it.")],
            );
        }
    }
    if !sick && !f.disks.is_empty() {
        add("disk-health", Health, Good, "All disks are healthy".into(), format!("{} checked: wear, temperature and their own warnings.", f.disks.len()), vec![]);
    }

    // What the log says.
    let all = |k: Trouble| f.log.iter().filter(move |l| l.kind == k);
    let on = |at: i64| {
        let (day, time) = clock(at);
        format!("{day}, {time}")
    };
    let day = |at: i64| {
        let d = clock(at).0;
        if d == clock(f.now).0 {
            "today".to_string()
        } else if d == clock(f.now - 86_400).0 {
            "yesterday".into()
        } else {
            format!("on {d}")
        }
    };
    let latest = |at: i64| format!("The latest was {} at {}.", day(at), clock(at).1);

    let mut stops: Vec<&LogEntry> = all(Trouble::SuddenStop).collect();
    stops.sort_by_key(|e| std::cmp::Reverse(e.at));
    if let Some(newest) = stops.first() {
        let mut fixes = vec![tip("Push in all power cables of the graphics card and the mainboard firmly.")];
        if y.ram_mhz >= 5600.0 || (y.ram_type == "DDR4" && y.ram_mhz >= 3200.0) {
            fixes.push(tip(format!("Your RAM runs at {:.0}, which needs EXPO or XMP. Turn that off in the BIOS for a few days. If the stops end, the RAM speed was the reason.", y.ram_mhz)));
        }
        fixes.push(tip("Watch the temperatures in a recording, and try another version of the graphics driver."));
        fixes.push(tip("If nothing helps, have the power supply checked."));
        // The last sign of life is all there is, unless something noted the stop itself.
        let moment = |e: &LogEntry| match (e.alive, e.exact) {
            (0, _) => ("before ", e.at),
            (t, true) => ("", t),
            (t, _) if e.at - t <= 300 => ("about ", t),
            (t, _) => ("after ", t),
        };
        let mut count: Vec<(&str, u32)> = Vec::new();
        let mut rows = Vec::new();
        for e in &stops {
            let (said, listed) = why(e, &f.log);
            match count.iter_mut().find(|w| w.0 == said) {
                Some(w) => w.1 += 1,
                None => count.push((said, 1)),
            }
            let (how, t) = moment(e);
            let ((d, time), (d2, again)) = (clock(t), clock(e.at));
            rows.push(vec![format!("{d}, {how}{time}"), if d == d2 { again } else { format!("{d2}, {again}") }, listed]);
        }
        count.sort_by_key(|w| std::cmp::Reverse(w.1));
        let (how, t) = moment(newest);
        let mut text = format!("The latest was {} {}{}. ", day(t), if how.is_empty() { "at " } else { how }, clock(t).1);
        // The list below has all of them; more than a few do not fit into a sentence.
        let few = if count.len() > 4 { 3 } else { count.len() };
        let mut v: Vec<String> = count[..few].iter().map(|(r, n)| format!("{} {r}", times(*n))).collect();
        let rest: u32 = count[few..].iter().map(|w| w.1).sum();
        if rest > 0 {
            v.push(format!("{} for other reasons", times(rest)));
        }
        text += &format!("It stopped {}. ", v.join("; "));
        let mut codes: Vec<u32> = stops.iter().map(|e| e.code).filter(|c| *c != 0).collect();
        codes.sort();
        codes.dedup();
        if codes.len() >= 4 {
            text += &format!("{} different stop codes rarely come from one driver. They point to the hardware: unstable RAM, the power supply or an overclock. ", codes.len());
        }
        let dips: Vec<String> = events(all(Trouble::PowerDip)).iter().map(|g| on(g[0].at)).collect();
        if !dips.is_empty() {
            text += &format!(
                "{} several disks lost power in the same moment ({}). If that was not a power cut at home, suspect the power supply. ",
                capital(&times(dips.len() as u32)),
                join(&dips[..dips.len().min(4)])
            );
        }
        text += "Games are often the trigger because they load the PC the most, but no game setting can fix this.";
        add("stops", Health, if unstable { Bad } else { Warn }, format!("The PC stopped without warning {} in 30 days", times(stops.len() as u32)), text, fixes);
        tables.push(("stops", table(&["Stopped", "Running again", "What Windows noted"], rows)));
    }

    let resets = events(all(Trouble::DisplayReset));
    if let Some(newest) = resets.first() {
        let restarts = resets.iter().filter(|g| g.iter().any(|e| e.code == 1)).count();
        let what = match restarts {
            0 => "If the driver has to restart, the picture freezes for seconds or the game closes.".to_string(),
            n if n == resets.len() => "The driver had to restart, which freezes the picture for seconds or closes the game.".into(),
            n => format!("{} the driver had to restart, which freezes the picture for seconds or closes the game.", capital(&times(n as u32))),
        };
        add(
            "display-reset",
            Health,
            Warn,
            format!("The graphics driver reported errors {} in 30 days", times(resets.len() as u32)),
            format!("{} {what}", latest(newest[newest.len() - 1].at)),
            vec![
                tip("Remove any overclock of the graphics card, also in MSI Afterburner."),
                tip("Install the latest driver, or an older one if this began after an update."),
            ],
        );
        let rows = resets.iter().map(|g| {
            let (start, end) = (g[g.len() - 1].at, g[0].at);
            let mut t = String::from(if g.iter().any(|e| e.code == 1) { "The driver had to restart" } else { "An error, the driver kept running" });
            if stops.iter().any(|s| s.at > end && s.alive != 0 && s.alive - end <= NEAR) {
                t += ", then the PC stopped";
            }
            vec![on(start), t]
        });
        tables.push(("display-reset", table(&["When", "What happened"], rows.collect())));
    }

    let hard = events(all(Trouble::HardwareError));
    if let Some(newest) = hard.first() {
        add(
            "hardware-error",
            Health,
            Warn,
            format!("The hardware reported errors {} in 30 days", times(hard.len() as u32)),
            format!("{} The PC corrected them, but they point to an unstable part.", latest(newest[newest.len() - 1].at)),
            vec![tip("Undo any overclock or undervolt of the processor and turn off EXPO or XMP to test. Then update the BIOS.")],
        );
        let part = |c: u32| match c {
            17 => "PCI Express: the graphics card, an SSD or their slot",
            46 | 47 => "Memory",
            _ => "Processor",
        };
        let rows = hard.iter().map(|g| {
            let mut parts: Vec<String> = Vec::new();
            for e in g {
                let p = part(e.code).to_string();
                if !parts.contains(&p) {
                    parts.push(p);
                }
            }
            // A bad contact can fill the log with thousands of them.
            vec![on(g[g.len() - 1].at), if g.len() > 1 { format!("{} ({} entries)", parts.join("; "), g.len()) } else { parts.join("; ") }]
        });
        tables.push(("hardware-error", table(&["When", "Where"], rows.collect())));
    }

    // One time that a disk does not answer often leaves several entries.
    let mut who: Vec<&str> = Vec::new();
    for e in all(Trouble::DiskError) {
        if !who.contains(&e.disk.as_str()) {
            who.push(&e.disk);
        }
    }
    let mut hits: Vec<(i64, &str, Vec<u32>)> = Vec::new();
    for w in &who {
        for g in events(all(Trouble::DiskError).filter(|e| e.disk == *w)) {
            hits.push((g[g.len() - 1].at, w, g.iter().map(|e| e.code).collect()));
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    if let Some(newest) = hits.first() {
        let fact = |label: &str| f.disks.iter().find(|d| d.label() == label);
        // Its letter is what people know a disk by.
        let short = |label: &str| fact(label).filter(|d| !d.letters.is_empty()).map_or(label.to_string(), |d| d.letters.join(", "));
        let mut named: Vec<String> = who.iter().filter(|w| !w.is_empty()).map(|w| short(w)).collect();
        named.sort();
        let title = match (named.len(), who.len()) {
            (1, 1) => format!("Disk {} had trouble {} in 30 days", named[0], times(hits.len() as u32)),
            (n, k) if n == k && k <= 4 => format!("Disks {} had trouble in 30 days", join(&named)),
            (_, 1) => format!("A disk had trouble {} in 30 days", times(hits.len() as u32)),
            (_, k) => format!("{k} disks had trouble in 30 days"),
        };
        // Did something else fail in the same moment? Then the disk is a victim, not the culprit.
        let near = |at: i64, k: Trouble| all(k).any(|e| (e.at - at).abs() <= NEAR);
        let others = |at: i64, me: &str| hits.iter().any(|h| h.1 != me && (h.0 - at).abs() <= NEAR);
        let shared = |h: &(i64, &str, Vec<u32>)| near(h.0, Trouble::DisplayReset) || near(h.0, Trouble::PowerDip) || others(h.0, h.1);
        let mut text = format!("{} While Windows waits for a disk, games freeze.", latest(newest.0));
        let mut fixes = Vec::new();
        if hits.iter().all(shared) {
            let mut with: Vec<String> = Vec::new();
            for (found, name) in [
                (hits.iter().any(|h| near(h.0, Trouble::DisplayReset)), "the graphics driver"),
                (hits.iter().any(|h| others(h.0, h.1)), "another disk"),
                (hits.iter().any(|h| near(h.0, Trouble::PowerDip)), "the power of several disks"),
            ] {
                if found {
                    with.push(name.into());
                }
            }
            text += &format!(
                " {} something else failed within the same two minutes: {}. One bad disk does not do that. The PC as a whole stood still, and {} probably fine.",
                if hits.len() == 1 { "That time," } else { "Each time," },
                join(&with),
                if who.len() == 1 { "the disk is" } else { "the disks are" }
            );
            fixes.push(if stops.is_empty() {
                tip("Undo any overclock, also of the RAM (EXPO or XMP), and push in all power cables firmly.")
            } else {
                tip("Find out why the PC stops first. This probably has the same cause.")
            });
            fixes.push(tip("If one of these disks ever shows up here alone, copy its files to another disk and test it."));
        } else {
            for w in who.iter().filter(|w| hits.iter().any(|h| h.1 == **w && !shared(h))).take(3) {
                if w.is_empty() {
                    fixes.push(tip("Keep a backup of your files. Then test the disks and update their firmware with the tool of the maker."));
                    continue;
                }
                let s = short(w);
                fixes.push(tip(format!("Copy the important files on {s} to another disk. Then test {s} and update its firmware with {}.", disk_tool(w))));
                if fact(w).is_some_and(|d| d.cable) {
                    fixes.push(tip(format!("{s} hangs on a cable. Push in both ends firmly, or try another SATA cable.")));
                }
            }
        }
        let dying = hits.iter().any(|h| h.2.contains(&52));
        add("disk-error", Health, if dying { Bad } else { Warn }, title, text, fixes);
        let rows = hits.iter().map(|h| vec![on(h.0), if h.1.is_empty() { "Unknown".into() } else { h.1.to_string() }, disk_words(&h.2).to_string()]);
        tables.push(("disk-error", table(&["When", "Disk", "What happened"], rows.collect())));
    }

    let slowed = events(all(Trouble::ProcessorHeldBack));
    if let Some(newest) = slowed.first() {
        add(
            "held-back",
            Health,
            Warn,
            "The BIOS slowed the processor down".into(),
            format!("Windows noted this {} in 30 days. {} The reasons are heat or a power limit.", times(slowed.len() as u32), latest(newest[newest.len() - 1].at)),
            vec![tip("Clean the cooler. On a laptop, use the original charger and the maker's performance mode.")],
        );
    }
    if f.log.is_empty() {
        add("log", Health, Good, "No crashes or hardware errors".into(), "The Windows log of the last 30 days is clean.".into(), vec![]);
    }

    // Programs.
    let mine: Vec<&Busy> = f.busy.iter().filter(|b| b.cpu >= 0.5).collect();
    let used: f32 = f.busy.iter().map(|b| b.cpu).sum::<f32>().min(100.0);
    let list = |v: &[&Busy]| v.iter().take(4).map(|b| format!("{} {:.0}%", nice_name(&b.exe), b.cpu)).collect::<Vec<_>>().join(", ");
    let can = |b: &Busy| program(&b.exe).is_none_or(|k| k.closing != Closing::Never);
    if used > 8.0 {
        let close: Vec<String> = mine.iter().filter(|b| b.cpu >= 1.0 && can(b)).take(6).map(|b| b.exe.clone()).collect();
        add(
            "busy",
            Background,
            if used > 25.0 { Bad } else { Warn },
            format!("Other programs use {used:.0}% of the processor right now"),
            format!("The most: {}. A game would have to share with them.", list(&mine)),
            if close.is_empty() { vec![tip("Wait until they are done, or restart the PC.")] } else { vec![doit("Close them before you play.", Action::Close(close))] },
        );
    } else {
        add("busy", Background, Good, "The PC is quiet".into(), format!("Programs in the background use {used:.0}% of the processor right now."), vec![]);
    }
    let heavy: Vec<Share> = {
        let mut v: Vec<Share> = f
            .busy
            .iter()
            .filter(|b| b.ram_mb > 400.0 && program(&b.exe).is_some_and(|k| k.closing == Closing::Suggest))
            .map(|b| Share { name: b.exe.clone(), ms: b.ram_mb })
            .collect();
        v.sort_by(|a, b| b.ms.total_cmp(&a.ms));
        v
    };
    let held: f32 = heavy.iter().map(|s| s.ms).sum();
    if held > 1500.0 && f.ram_avail_mb < y.ram_gb * 1024.0 * 0.5 {
        add(
            "ram-held",
            Background,
            Tip,
            format!("Open programs hold {:.1} GB of RAM", held / 1024.0),
            format!("The most: {}.", heavy.iter().take(3).map(|s| format!("{} {:.1} GB", nice_name(&s.name), s.ms / 1024.0)).collect::<Vec<_>>().join(", ")),
            vec![doit("Close them before you play.", Action::Close(heavy.iter().take(6).map(|s| s.name.clone()).collect()))],
        );
    }
    let on = f.startup.iter().filter(|s| s.on).count();
    if on > 8 {
        let mut n: Vec<String> = f.startup.iter().filter(|s| s.on).map(|s| if program(&s.exe).is_some() { nice_name(&s.exe) } else { s.name.clone() }).collect();
        n.dedup();
        add(
            "startup",
            Background,
            Tip,
            format!("{on} programs start together with Windows"),
            format!("Among them: {}. Each takes some memory and processor time all day.", n.iter().take(6).cloned().collect::<Vec<_>>().join(", ")),
            vec![doit("Turn off the ones you do not need every day.", Action::Settings("ms-settings:startupapps".into()))],
        );
    } else {
        add("startup", Background, Good, if on == 1 { "1 program starts with Windows".into() } else { format!("{on} programs start with Windows") }, "That is a healthy number.".into(), vec![]);
    }
    if f.wifi == Some(true) {
        add(
            "wifi",
            Hardware,
            Tip,
            "You are online over Wi-Fi".into(),
            "In online games Wi-Fi can cause lag that has nothing to do with FPS.".into(),
            vec![tip("Use a network cable for online games if you can.")],
        );
    }

    for (id, t) in tables {
        if let Some(c) = out.iter_mut().find(|c| c.id == id) {
            c.times = t;
        }
    }
    out.sort_by(|a, b| b.status.cmp(&a.status));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DisplayInfo, GpuInfo};

    fn healthy() -> Facts {
        let mut f = Facts { game_mode: true, gpu_scheduling: Some(true), clock_hz: 10_000_000, now: NOW, pagefile_mb: 4096.0, ram_avail_mb: 20_000.0, ..Default::default() };
        f.power = Power { name: "Balanced".into(), plan: Plan::Balanced, max_state: 100, ..Default::default() };
        f.system.ram_gb = 32.0;
        (f.system.ram_sticks, f.system.ram_channels) = (2, 2);
        (f.system.ram_mhz, f.system.ram_rated_mhz) = (6000.0, 6000.0);
        f.system.ram_type = "DDR5".into();
        f.system.gpus.push(GpuInfo {
            name: "NVIDIA GeForce RTX 5080".into(),
            vendor: "NVIDIA".into(),
            discrete: true,
            has_display: true,
            driver: "621.47".into(),
            driver_date: "2026-11-28".into(),
            pcie_gen_max: 5,
            pcie_width_max: 16,
            pcie_width_now: 8,
            resizable_bar: Some(true),
            ..Default::default()
        });
        f.system.displays.push(DisplayInfo { hz: 240.0, max_hz: 240.0, gpu: "NVIDIA GeForce RTX 5080".into(), primary: true, ..Default::default() });
        f.drives.push(DriveFact { letter: "C:".into(), total_gb: 1000.0, free_gb: 300.0, system: true, ..Default::default() });
        f.disks.push(DiskFact { name: "SSD".into(), worn: Some(3.0), ..Default::default() });
        f
    }

    /// A simple clock without time zones. The check in `healthy` is made on day 12 at 12:00.
    fn clock(t: i64) -> (String, String) {
        (format!("Day {}", t.div_euclid(86_400) - 20_800), format!("{:02}:{:02}", t.rem_euclid(86_400) / 3600, t.rem_euclid(3600) / 60))
    }
    fn judge(f: &Facts) -> Vec<Check> {
        super::judge(f, &clock)
    }
    const NOW: i64 = 1_798_200_000;
    /// Minutes before the check.
    fn entry(kind: Trouble, minutes: i64, code: u32) -> LogEntry {
        LogEntry { kind, at: NOW - minutes * 60, code, ..Default::default() }
    }
    fn stop(minutes: i64, code: u32, alive: i64) -> LogEntry {
        LogEntry { alive: NOW - alive * 60, ..entry(Trouble::SuddenStop, minutes, code) }
    }
    fn on_disk(minutes: i64, code: u32, disk: &str) -> LogEntry {
        LogEntry { disk: disk.into(), ..entry(Trouble::DiskError, minutes, code) }
    }

    fn find<'a>(c: &'a [Check], id: &str) -> &'a Check {
        c.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("{id} missing"))
    }

    #[test]
    fn a_healthy_pc_has_nothing_to_fix() {
        let c = judge(&healthy());
        assert!(c.iter().all(|c| c.status == Status::Good), "{:#?}", c.iter().filter(|c| c.status != Status::Good).collect::<Vec<_>>());
        // Eight lanes of the fifth generation are as good as sixteen of the fourth.
        assert_eq!(find(&c, "pcie").status, Status::Good);
    }

    #[test]
    fn finds_what_is_wrong() {
        let mut f = healthy();
        f.power.max_state = 99;
        f.background_recording = true;
        f.game_mode = false;
        f.system.ram_mhz = 4800.0;
        f.system.displays[0].hz = 60.0;
        f.system.gpus[0].driver_date = "2026-01-10".into();
        let codes = [(0, 20), (0x116, 6), (0x113, 1), (0x1a, 4)].iter().flat_map(|(c, n)| vec![*c; *n]);
        f.log = codes.enumerate().map(|(i, c)| stop(2880 + i as i64 * 60, c, 2882 + i as i64 * 60)).collect();
        f.log.extend([entry(Trouble::PowerDip, 5, 0), entry(Trouble::PowerDip, 1000, 0)]);
        f.busy = vec![Busy { exe: "chrome.exe".into(), cpu: 20.0, ram_mb: 4000.0 }, Busy { exe: "MsMpEng.exe".into(), cpu: 12.0, ram_mb: 300.0 }];
        let c = judge(&f);
        assert_eq!(find(&c, "power").status, Status::Bad);
        assert_eq!(find(&c, "recording").status, Status::Warn);
        assert_eq!(find(&c, "game-mode").status, Status::Tip);
        // Never faster RAM for a PC that stops by itself.
        assert_eq!(find(&c, "ram-speed").status, Status::Tip);
        assert!(!find(&c, "ram-speed").fixes[0].text.contains("EXPO"));
        let calm = judge(&Facts { log: vec![], ..f.clone() });
        assert_eq!(find(&calm, "ram-speed").status, Status::Warn);
        assert_eq!(find(&c, "refresh").status, Status::Warn);
        assert!(find(&c, "driver").title.contains("11 months"), "{}", find(&c, "driver").title);
        assert!(find(&c, "stops").title.contains("31 times"));
        let text = &find(&c, "stops").text;
        assert!(text.contains("on Day 10 about 11:58") && text.contains("20 times without a trace") && text.contains("7 times in the graphics driver"), "{text}");
        assert!(text.contains("Twice several disks lost power in the same moment (Day 12, 11:55 and Day 11, 19:20)"), "{text}");
        assert_eq!(find(&c, "stops").times.rows.len(), 31);
        let busy = find(&c, "busy");
        // The virus scanner must not be offered for closing.
        assert_eq!(busy.fixes[0].action, Some(Action::Close(vec!["chrome.exe".into()])));
        assert_eq!(c[0].status, Status::Bad);
        for c in &c {
            assert!(c.text.ends_with('.') && !c.text.contains("  ") && !c.title.ends_with('.'), "{c:?}");
            assert!(c.fixes.iter().all(|x| x.text.ends_with('.')), "{c:?}");
            assert!(c.status == Status::Good || !c.fixes.is_empty(), "{c:?}");
        }
    }

    #[test]
    fn every_stop_has_a_time_and_a_reason() {
        let mut f = healthy();
        f.log = vec![
            // The crash file knows the moment.
            LogEntry { exact: true, ..stop(10, 0x116, 14) },
            // Only a last sign of life, long before.
            stop(60, 0, 100),
            // An error of the graphics driver one minute before the end.
            stop(300, 0, 301),
            entry(Trouble::DisplayReset, 302, 1),
            LogEntry { exact: true, button: true, ..stop(400, 0, 401) },
            stop(500, 0, 501),
            entry(Trouble::PowerDip, 501, 0),
            LogEntry { sleep: true, ..stop(1000, 0, 1001) },
            // Nothing at all is known about the time before.
            LogEntry { alive: 0, ..stop(2000, 0x133, 0) },
        ];
        // The order in the log does not matter.
        f.log.reverse();
        let c = judge(&f);
        let s = find(&c, "stops");
        let rows: Vec<String> = s.times.rows.iter().map(|r| r.join(" | ")).collect();
        assert_eq!(
            rows,
            [
                "Day 12, 11:46 | 11:50 | In the graphics driver (0x116)",
                "Day 12, after 10:20 | 11:00 | No trace: a power cut, a freeze or the reset button",
                "Day 12, about 06:59 | 07:00 | No trace, but right after an error of the graphics driver",
                "Day 12, 05:19 | 05:20 | Switched off with the power button, so it was probably frozen",
                "Day 12, about 03:39 | 03:40 | The power went away: several disks lost it first",
                "Day 11, about 19:19 | 19:20 | On the way to sleep or back",
                "Day 11, before 02:40 | 02:40 | In a driver or in Windows itself (0x133)",
            ]
        );
        assert!(s.title.contains("7 times") && s.text.starts_with("The latest was today at 11:46. "), "{s:?}");
        let g = find(&c, "display-reset");
        assert_eq!(g.times.rows, [["Day 12, 06:58", "The driver had to restart, then the PC stopped"]]);
        // Seven reasons are too many for a sentence.
        assert!(s.text.contains("; 4 times for other reasons. "), "{}", s.text);
        assert!(!s.text.contains("different stop codes"));
        f.log = [0x116, 0xa, 0x1a, 0xef, 0x1a].iter().enumerate().map(|(i, c)| stop(100 + i as i64 * 100, *c, 101 + i as i64 * 100)).collect();
        assert!(find(&judge(&f), "stops").text.contains("4 different stop codes rarely come from one driver. They point to the hardware"));
    }

    #[test]
    fn a_stop_over_midnight_names_both_days() {
        let mut f = healthy();
        f.log = vec![stop(12 * 60 - 3, 0, 12 * 60 + 5)];
        let c = judge(&f);
        assert_eq!(find(&c, "stops").times.rows[0][..2], ["Day 11, after 23:55", "Day 12, 00:03"]);
        assert!(find(&c, "stops").text.starts_with("The latest was yesterday after 23:55. "));
    }

    #[test]
    fn several_entries_of_the_graphics_driver_are_one_error() {
        let mut f = healthy();
        f.log = [(100, 0), (101, 1), (102, 0), (103, 0), (500, 0), (900, 0)].map(|(m, c)| entry(Trouble::DisplayReset, m, c)).into();
        let c = judge(&f);
        let g = find(&c, "display-reset");
        assert!(g.title.contains("3 times") && g.text.contains("Once the driver had to restart"), "{g:?}");
        assert_eq!(g.times.rows[0], ["Day 12, 10:17", "The driver had to restart"]);
        assert_eq!(g.times.rows[2], ["Day 11, 21:00", "An error, the driver kept running"]);
    }

    #[test]
    fn hardware_errors_say_where_and_how_many() {
        let mut f = healthy();
        f.log = (0..50).map(|m| entry(Trouble::HardwareError, 100 + m, 17)).collect();
        f.log.extend([entry(Trouble::HardwareError, 120, 47), entry(Trouble::HardwareError, 900, 19)]);
        let c = judge(&f);
        let h = find(&c, "hardware-error");
        assert!(h.title.contains("twice"), "{}", h.title);
        assert_eq!(h.times.rows[0][1], "PCI Express: the graphics card, an SSD or their slot; Memory (51 entries)");
        assert_eq!(h.times.rows[1], ["Day 11, 21:00", "Processor"]);
    }

    fn with_disks() -> Facts {
        let mut f = healthy();
        f.disks = vec![
            DiskFact { name: "Samsung SSD 990 PRO 2TB".into(), letters: vec!["C:".into()], ..Default::default() },
            DiskFact { name: "CT2000MX500SSD1".into(), letters: vec!["D:".into(), "E:".into()], cable: true, ..Default::default() },
        ];
        f
    }

    #[test]
    fn a_bad_disk_is_named() {
        let mut f = with_disks();
        let d = f.disks[1].label();
        assert_eq!(d, "CT2000MX500SSD1 (D:, E:)");
        // The reset and the second try belong to the same moment.
        f.log = vec![on_disk(60, 153, &d), on_disk(61, 129, &d), on_disk(3000, 7, &d)];
        let c = judge(&f);
        let x = find(&c, "disk-error");
        assert_eq!(x.title, "Disk D:, E: had trouble twice in 30 days");
        assert_eq!(x.times.rows, [["Day 12, 10:59", &d, "Did not answer and was reset"], ["Day 10, 10:00", &d, "A damaged spot could not be read"]]);
        assert!(x.fixes[0].text.contains("Crucial Storage Executive") && x.fixes[1].text.contains("SATA cable"), "{x:?}");
        assert_eq!(x.status, Status::Warn);
        // A disk that announces its end is urgent, and one in a slot has no cable.
        let s = f.disks[0].label();
        f.log = vec![on_disk(60, 52, &s)];
        let c = judge(&f);
        let x = find(&c, "disk-error");
        assert_eq!((x.title.as_str(), x.status, x.fixes.len()), ("Disk C: had trouble once in 30 days", Status::Bad, 1));
        assert!(x.fixes[0].text.contains("Samsung Magician"));
        // One that is not in the PC any more keeps its model, one without a name stays honest.
        f.log = vec![on_disk(60, 11, "Old Disk 500GB")];
        assert_eq!(find(&judge(&f), "disk-error").title, "Disk Old Disk 500GB had trouble once in 30 days");
        f.log = vec![on_disk(60, 129, ""), on_disk(900, 129, "")];
        let c = judge(&f);
        let x = find(&c, "disk-error");
        assert_eq!((x.title.as_str(), x.times.rows[1][1].as_str()), ("A disk had trouble twice in 30 days", "Unknown"));
    }

    #[test]
    fn a_disk_is_not_blamed_when_the_whole_pc_stood_still() {
        let mut f = with_disks();
        let (a, b) = (f.disks[0].label(), f.disks[1].label());
        f.log = vec![entry(Trouble::DisplayReset, 602, 1), on_disk(601, 129, &a), on_disk(600, 129, &b), on_disk(600, 153, &b), stop(100, 0, 101)];
        let c = judge(&f);
        let x = find(&c, "disk-error");
        assert_eq!(x.title, "Disks C: and D:, E: had trouble in 30 days");
        assert_eq!(x.times.rows.len(), 2);
        assert!(x.text.contains("two minutes: the graphics driver and another disk. One bad disk does not do that."), "{}", x.text);
        assert!(x.fixes[0].text.contains("why the PC stops") && !x.fixes.iter().any(|f| f.text.contains("Samsung")), "{x:?}");
        // Later one of them fails alone, so it is to be looked at after all, and only that one.
        f.log.push(on_disk(5000, 129, &b));
        let c = judge(&f);
        let x = find(&c, "disk-error");
        assert!(!x.text.contains("does not do that") && x.fixes[0].text.starts_with("Copy the important files on D:, E:"), "{x:?}");
        assert!(!x.fixes.iter().any(|f| f.text.contains("Samsung")));
    }

    #[test]
    fn dates() {
        assert_eq!(days("1970-01-01"), Some(0));
        assert_eq!(days("2026-12-25"), Some(20_812));
        assert_eq!(days("2024-02-29").unwrap() + 1, days("2024-03-01").unwrap());
        assert_eq!(days(""), None);
    }
}
