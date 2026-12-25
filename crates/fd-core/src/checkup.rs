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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Startup {
    pub name: String,
    pub exe: String,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Trouble {
    SuddenStop,
    DisplayReset,
    HardwareError,
    DiskError,
    ProcessorHeldBack,
    /// Several disks vanished in the same moment, which happens when their power goes away.
    PowerDip,
}

/// What a Windows stop code usually points to.
fn stop_reason(code: u32) -> &'static str {
    match code {
        0 => "without a trace, as in a power cut, a freeze or a push on the reset button",
        0x113 | 0x116 | 0x117 | 0x119 | 0x141 | 0x142 | 0x10e => "in the graphics driver",
        0x1a | 0x4e | 0x12b | 0x50 | 0x139 | 0x109 => "because of broken data in memory",
        0x124 => "because the processor reported a hardware error",
        0x154 | 0x7a | 0x77 | 0xef | 0xf4 | 0x24 => "because Windows could not read its own data from memory or disk",
        _ => "in a driver or in Windows itself",
    }
}

/// Something the Windows log has recorded in the last 30 days.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogFact {
    pub kind: Trouble,
    pub count: u32,
    /// Unix time of the latest one.
    pub last: i64,
    /// Stop codes with how often each came; 0 = the PC went off without leaving one.
    #[serde(default)]
    pub codes: Vec<(u32, u32)>,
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
    pub log: Vec<LogFact>,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub group: Group,
    pub status: Status,
    pub title: String,
    pub text: String,
    pub fixes: Vec<Fix>,
}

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

fn ago(now: i64, then: i64) -> String {
    match (now - then).max(0) / 86_400 {
        0 => "today".into(),
        1 => "yesterday".into(),
        d => format!("{d} days ago"),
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

pub fn judge(f: &Facts) -> Vec<Check> {
    let mut out: Vec<Check> = Vec::new();
    let mut add = |id: &str, group: Group, status: Status, title: String, text: String, fixes: Vec<Fix>| {
        out.push(Check { id: id.into(), group, status, title, text, fixes });
    };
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
    let unstable = f.log.iter().any(|l| l.kind == Trouble::SuddenStop && l.count > 2);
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
        let letters = if d.letters.is_empty() { String::new() } else { format!(" ({})", d.letters.join(", ")) };
        if d.failing {
            sick = true;
            add(
                "disk-health",
                Health,
                Bad,
                format!("The disk {}{letters} says it is failing", d.name),
                "Its own health check reports a serious problem.".into(),
                vec![tip("Copy your important files somewhere else today, then replace the disk.")],
            );
        } else if d.worn.is_some_and(|w| w >= 90.0) {
            sick = true;
            add(
                "disk-health",
                Health,
                Warn,
                format!("The SSD {}{letters} is worn", d.name),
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
                format!("The SSD {}{letters} is hot", d.name),
                format!("It is at {:.0} °C. Above about 80 °C SSDs slow down, and games stutter while loading.", d.temp_c.unwrap_or(0.0)),
                vec![tip("Put a heat sink on it, or let more air reach it.")],
            );
        }
    }
    if !sick && !f.disks.is_empty() {
        add("disk-health", Health, Good, "All disks are healthy".into(), format!("{} checked: wear, temperature and their own warnings.", f.disks.len()), vec![]);
    }

    // What the log says.
    let log = |k: Trouble| f.log.iter().find(|l| l.kind == k);
    if let Some(l) = log(Trouble::SuddenStop) {
        let mut fixes = vec![tip("Push in all power cables of the graphics card and the mainboard firmly.")];
        if y.ram_mhz >= 5600.0 || (y.ram_type == "DDR4" && y.ram_mhz >= 3200.0) {
            fixes.push(tip(format!("Your RAM runs at {:.0}, which needs EXPO or XMP. Turn that off in the BIOS for a few days. If the stops end, the RAM speed was the reason.", y.ram_mhz)));
        }
        fixes.push(tip("Watch the temperatures in a recording, and try another version of the graphics driver."));
        fixes.push(tip("If nothing helps, have the power supply checked."));
        let mut why: Vec<(&str, u32)> = Vec::new();
        for (code, n) in &l.codes {
            let r = stop_reason(*code);
            match why.iter_mut().find(|w| w.0 == r) {
                Some(w) => w.1 += n,
                None => why.push((r, *n)),
            }
        }
        why.sort_by_key(|w| std::cmp::Reverse(w.1));
        let mut text = format!("The latest was {}. ", ago(f.now, l.last));
        if !why.is_empty() {
            let v: Vec<String> = why.iter().map(|(r, n)| format!("{} {r}", times(*n))).collect();
            text += &format!("It stopped {}. ", v.join("; "));
        }
        if let Some(d) = log(Trouble::PowerDip) {
            text += &format!("{} several disks lost power in the same moment. If that was not a power cut at home, suspect the power supply. ", capital(&times(d.count)));
        }
        text += "Games are often the trigger because they load the PC the most, but no game setting can fix this.";
        add("stops", Health, if unstable { Bad } else { Warn }, format!("The PC stopped without warning {} in 30 days", times(l.count)), text, fixes);
    }
    if let Some(l) = log(Trouble::DisplayReset) {
        add(
            "display-reset",
            Health,
            Warn,
            format!("The graphics driver reported errors {} in 30 days", times(l.count)),
            format!("The latest was {}. When the driver has to restart, the picture freezes for seconds or the game closes.", ago(f.now, l.last)),
            vec![
                tip("Remove any overclock of the graphics card, also in MSI Afterburner."),
                tip("Install the latest driver, or an older one if this began after an update."),
            ],
        );
    }
    if let Some(l) = log(Trouble::HardwareError) {
        add(
            "hardware-error",
            Health,
            Warn,
            format!("The hardware reported errors {} in 30 days", times(l.count)),
            format!("The latest was {}. The PC corrected them, but they point to an unstable part.", ago(f.now, l.last)),
            vec![tip("Undo any overclock or undervolt of the processor and turn off EXPO or XMP to test. Then update the BIOS.")],
        );
    }
    if let Some(l) = log(Trouble::DiskError) {
        add(
            "disk-error",
            Health,
            Warn,
            format!("A disk had trouble {} in 30 days", times(l.count)),
            format!("The latest was {}. While Windows waits for such a disk, games freeze.", ago(f.now, l.last)),
            vec![tip("Back up your files, then update the SSD's firmware with the tool of its maker. For disks with a cable, try another one.")],
        );
    }
    if let Some(l) = log(Trouble::ProcessorHeldBack) {
        add(
            "held-back",
            Health,
            Warn,
            "The BIOS slowed the processor down".into(),
            format!("Windows noted this {} in 30 days, last {}. The reasons are heat or a power limit.", times(l.count), ago(f.now, l.last)),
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

    out.sort_by(|a, b| b.status.cmp(&a.status));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DisplayInfo, GpuInfo};

    fn healthy() -> Facts {
        let mut f = Facts { game_mode: true, gpu_scheduling: Some(true), clock_hz: 10_000_000, now: 1_798_200_000, pagefile_mb: 4096.0, ram_avail_mb: 20_000.0, ..Default::default() };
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
        f.log = vec![
            LogFact { kind: Trouble::SuddenStop, count: 31, last: f.now - 86_400 * 2, codes: vec![(0, 20), (0x116, 6), (0x113, 1), (0x1a, 4)] },
            LogFact { kind: Trouble::PowerDip, count: 2, last: f.now, codes: vec![] },
        ];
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
        assert!(text.contains("2 days ago") && text.contains("20 times without a trace") && text.contains("7 times in the graphics driver"), "{text}");
        assert!(text.contains("Twice several disks"), "{text}");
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
    fn dates() {
        assert_eq!(days("1970-01-01"), Some(0));
        assert_eq!(days("2026-12-25"), Some(20_812));
        assert_eq!(days("2024-02-29").unwrap() + 1, days("2024-03-01").unwrap());
        assert_eq!(days(""), None);
    }
}
