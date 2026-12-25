//! Everything a recording holds. Plain data with no Windows in it, so the diagnosis can be
//! tested on any machine and old recordings stay readable.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Bumped when the saved format changes in a way older files need help with.
pub const FORMAT: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PresentMode {
    #[default]
    Unknown,
    /// Old exclusive fullscreen.
    LegacyFlip,
    LegacyCopy,
    /// The game's picture goes straight to the screen. The good case.
    IndependentFlip,
    /// Straight to the screen on its own hardware layer. Also good.
    HardwareComposed,
    /// Windows mixes the game with other windows first. Costs a little delay.
    ComposedFlip,
    ComposedCopyGpu,
    ComposedCopyCpu,
}

impl PresentMode {
    pub fn is_direct(self) -> bool {
        matches!(self, Self::LegacyFlip | Self::LegacyCopy | Self::IndependentFlip | Self::HardwareComposed)
    }
    pub fn is_composed(self) -> bool {
        matches!(self, Self::ComposedFlip | Self::ComposedCopyGpu | Self::ComposedCopyCpu)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::LegacyFlip => "Exclusive fullscreen",
            Self::LegacyCopy => "Fullscreen copy",
            Self::IndependentFlip => "Direct to screen",
            Self::HardwareComposed => "Direct to screen (own layer)",
            Self::ComposedFlip => "Mixed by Windows",
            Self::ComposedCopyGpu => "Windowed copy",
            Self::ComposedCopyCpu => "Windowed copy (CPU)",
        }
    }
}

/// One frame the game handed to Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "FrameRow", into = "FrameRow")]
pub struct Frame {
    /// When the game asked for it to be shown, in seconds since the recording started.
    pub t: f64,
    /// Time since the previous frame, in milliseconds. 1000 divided by this is the FPS.
    pub ms: f32,
    /// How long the game was held inside the "show this" call.
    pub present_ms: f32,
    /// How long the graphics card worked on this frame.
    pub gpu_ms: f32,
    /// Time between this picture and the previous one appearing on screen. 0 if never shown.
    pub shown_ms: f32,
    /// From the "show this" call until it was on screen. 0 if unknown.
    pub latency_ms: f32,
    pub mode: PresentMode,
    /// 0 = VSync off, 1 = every refresh, 2 = every second refresh. -1 = unknown.
    pub sync: i8,
    pub tearing: bool,
    pub dropped: bool,
}

/// Saved as a short array to keep files small.
#[derive(Serialize, Deserialize)]
struct FrameRow(f64, f32, f32, f32, f32, f32, PresentMode, i8, u8);

fn r3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

impl From<Frame> for FrameRow {
    fn from(f: Frame) -> Self {
        FrameRow(
            (f.t * 1e6).round() / 1e6,
            r3(f.ms),
            r3(f.present_ms),
            r3(f.gpu_ms),
            r3(f.shown_ms),
            r3(f.latency_ms),
            f.mode,
            f.sync,
            f.tearing as u8 | (f.dropped as u8) << 1,
        )
    }
}
impl From<FrameRow> for Frame {
    fn from(r: FrameRow) -> Self {
        Frame {
            t: r.0,
            ms: r.1,
            present_ms: r.2,
            gpu_ms: r.3,
            shown_ms: r.4,
            latency_ms: r.5,
            mode: r.6,
            sync: r.7,
            tearing: r.8 & 1 != 0,
            dropped: r.8 & 2 != 0,
        }
    }
}

/// Something with a name and an amount of time, for "who used the processor" style lists.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub name: String,
    pub ms: f32,
}

/// What a waiting thread was waiting for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WaitKind {
    #[default]
    Unknown,
    /// Waiting for another thread, an event or a lock.
    Signal,
    /// Sleeping on purpose (a timer).
    Sleep,
    /// Waiting for data to come back from disk into memory.
    PageIn,
    /// Waiting inside Windows or a driver, typically for a device.
    Kernel,
    /// Another program or Windows itself froze the thread.
    Suspended,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadUse {
    pub tid: u32,
    pub name: String,
    /// Time actually running on a processor core.
    pub run_ms: f32,
    /// Time it wanted to run but no core was free.
    pub ready_ms: f32,
    /// Longest single wait that touched this window, and why it waited.
    pub longest_wait_ms: f32,
    pub wait: WaitKind,
    /// Who ended that wait ("System", another program, or empty for the game itself).
    pub woken_by: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DriverUse {
    /// Driver file name, for example `nvlddmkm.sys`.
    pub name: String,
    pub total_ms: f32,
    pub max_ms: f32,
    pub count: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileUse {
    pub path: String,
    pub mb: f32,
    pub count: u32,
    /// Slowest single request.
    pub max_ms: f32,
}

/// What the frames in a stretch really depended on, followed backwards from the moment they were
/// handed over: wherever a thread waited, the trail continues with whoever ended the wait. Unlike
/// the figures in [`Breakdown`] these do not overlap; they add up to `len_ms`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trail {
    pub len_ms: f32,
    /// The game's own code was running.
    pub run_ms: f32,
    /// It could have run, but other work had all the cores.
    pub starved_ms: f32,
    /// The graphics card was working on the game's frames.
    pub gpu_ms: f32,
    /// The graphics card was busy with another program.
    pub gpu_other_ms: f32,
    pub disk_ms: f32,
    /// Memory had to be read back from disk.
    pub paging_ms: f32,
    /// A timer or the screen's refresh: held back on purpose.
    pub pause_ms: f32,
    /// Another program, Windows or a driver, see `others`.
    pub other_ms: f32,
    pub unknown_ms: f32,
    /// Threads whose code was running.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<Share>,
    /// Program files in which that code sits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<Share>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Share>,
}

impl Trail {
    pub fn frac(&self, ms: f32) -> f32 {
        if self.len_ms <= 0.0 { 0.0 } else { (ms / self.len_ms).clamp(0.0, 1.0) }
    }

    pub fn module(&self, name: &str) -> f32 {
        self.modules.iter().filter(|m| m.name.eq_ignore_ascii_case(name)).map(|m| m.ms).sum()
    }

    fn add(&mut self, o: &Trail) {
        self.len_ms += o.len_ms;
        self.run_ms += o.run_ms;
        self.starved_ms += o.starved_ms;
        self.gpu_ms += o.gpu_ms;
        self.gpu_other_ms += o.gpu_other_ms;
        self.disk_ms += o.disk_ms;
        self.paging_ms += o.paging_ms;
        self.pause_ms += o.pause_ms;
        self.other_ms += o.other_ms;
        self.unknown_ms += o.unknown_ms;
        merge_shares(&mut self.threads, &o.threads);
        merge_shares(&mut self.modules, &o.modules);
        merge_shares(&mut self.others, &o.others);
    }
}

/// Where time went inside one stretch of the recording. All values are milliseconds of wall
/// clock unless they say otherwise, and different rows can overlap.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Breakdown {
    /// Length of the stretch.
    pub len_ms: f32,
    /// The game had work on the graphics card, running or standing in line there.
    pub gpu_ms: f32,
    /// The same for other programs. Both can wait in line at once, so see [`CardUse`] for who got the time.
    pub gpu_other_ms: f32,
    /// At least one of the game's main threads was running.
    pub cpu_ms: f32,
    /// Busiest single thread of the game.
    pub top_thread_ms: f32,
    /// All game threads added up.
    pub game_cpu_ms: f32,
    /// All other programs added up.
    pub other_cpu_ms: f32,
    /// Main game threads were ready to run but no core was free, and nothing else ran for the game.
    pub starved_ms: f32,
    /// Main game threads were stuck reading missing memory back from disk.
    pub paging_ms: f32,
    /// The game had disk requests open while none of its main threads ran.
    pub disk_wait_ms: f32,
    /// The game had disk requests open at all.
    pub disk_ms: f32,
    /// Direct3D 12 was building shaders for the game.
    pub shader_ms: f32,
    /// How many of those had to be compiled from scratch.
    pub shader_misses: u32,
    /// Drivers interrupted the cores the game was using.
    pub driver_ms: f32,
    /// None of the above: the game was waiting for a timer, a lock or the network.
    pub idle_ms: f32,

    pub page_reads: u32,
    pub disk_mb: f32,
    pub other_disk_mb: f32,
    /// Slowest disk request that finished here, for the game.
    pub disk_max_ms: f32,

    #[serde(default)]
    pub trail: Trail,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ThreadUse>,
    /// Which program files the game's main threads were executing in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<Share>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Share>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpu_others: Vec<Share>,
    /// Other programs' disk use. Megabytes here, not milliseconds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disk_others: Vec<Share>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drivers: Vec<DriverUse>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileUse>,
}

pub(crate) fn merge_shares(into: &mut Vec<Share>, from: &[Share]) {
    for f in from {
        match into.iter_mut().find(|s| s.name == f.name) {
            Some(s) => s.ms += f.ms,
            None => into.push(f.clone()),
        }
    }
    into.sort_by(|a, b| b.ms.total_cmp(&a.ms));
}

impl Breakdown {
    /// Adds another stretch to this one, so that many seconds become one total.
    pub fn add(&mut self, o: &Breakdown) {
        self.len_ms += o.len_ms;
        self.gpu_ms += o.gpu_ms;
        self.gpu_other_ms += o.gpu_other_ms;
        self.cpu_ms += o.cpu_ms;
        self.top_thread_ms += o.top_thread_ms;
        self.game_cpu_ms += o.game_cpu_ms;
        self.other_cpu_ms += o.other_cpu_ms;
        self.starved_ms += o.starved_ms;
        self.paging_ms += o.paging_ms;
        self.disk_wait_ms += o.disk_wait_ms;
        self.disk_ms += o.disk_ms;
        self.shader_ms += o.shader_ms;
        self.shader_misses += o.shader_misses;
        self.driver_ms += o.driver_ms;
        self.idle_ms += o.idle_ms;
        self.page_reads += o.page_reads;
        self.disk_mb += o.disk_mb;
        self.other_disk_mb += o.other_disk_mb;
        self.disk_max_ms = self.disk_max_ms.max(o.disk_max_ms);
        self.trail.add(&o.trail);
        for t in &o.threads {
            match self.threads.iter_mut().find(|x| x.tid == t.tid) {
                Some(x) => {
                    x.run_ms += t.run_ms;
                    x.ready_ms += t.ready_ms;
                    if t.longest_wait_ms > x.longest_wait_ms {
                        x.longest_wait_ms = t.longest_wait_ms;
                        x.wait = t.wait;
                        x.woken_by = t.woken_by.clone();
                    }
                    if x.name.is_empty() {
                        x.name = t.name.clone();
                    }
                }
                None => self.threads.push(t.clone()),
            }
        }
        self.threads.sort_by(|a, b| b.run_ms.total_cmp(&a.run_ms));
        merge_shares(&mut self.modules, &o.modules);
        merge_shares(&mut self.others, &o.others);
        merge_shares(&mut self.gpu_others, &o.gpu_others);
        merge_shares(&mut self.disk_others, &o.disk_others);
        for d in &o.drivers {
            match self.drivers.iter_mut().find(|x| x.name == d.name) {
                Some(x) => {
                    x.total_ms += d.total_ms;
                    x.max_ms = x.max_ms.max(d.max_ms);
                    x.count += d.count;
                }
                None => self.drivers.push(d.clone()),
            }
        }
        self.drivers.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
        for f in &o.files {
            match self.files.iter_mut().find(|x| x.path == f.path) {
                Some(x) => {
                    x.mb += f.mb;
                    x.count += f.count;
                    x.max_ms = x.max_ms.max(f.max_ms);
                }
                None => self.files.push(f.clone()),
            }
        }
        self.files.sort_by(|a, b| b.max_ms.total_cmp(&a.max_ms));
    }

    /// Keeps only the first entries of each list, to keep saved recordings small.
    pub fn shorten(&mut self, n: usize) {
        self.threads.truncate(n);
        self.modules.truncate(n);
        self.others.truncate(n);
        self.gpu_others.truncate(n);
        self.disk_others.truncate(n);
        self.drivers.truncate(n);
        self.files.truncate(n);
        self.trail.threads.truncate(n);
        self.trail.modules.truncate(n);
        self.trail.others.truncate(n);
    }

    /// Share of the stretch, 0 to 1.
    pub fn frac(&self, ms: f32) -> f32 {
        if self.len_ms <= 0.0 { 0.0 } else { (ms / self.len_ms).clamp(0.0, 1.0) }
    }
}

/// How the graphics card divided its time, by Windows' own accounting (what Task Manager shows).
/// Unlike [`Breakdown::gpu_ms`] this leaves out work that only stands in line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CardUse {
    pub len_ms: f32,
    pub game_ms: f32,
    /// Frames of the game in this stretch, the ones at its ends in part.
    #[serde(default)]
    pub frames: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Share>,
}

impl CardUse {
    pub fn others_ms(&self) -> f32 {
        self.others.iter().map(|o| o.ms).sum()
    }

    /// The card's own work for one picture of the game, without standing in line. None if unknown.
    pub fn each_ms(&self) -> Option<f32> {
        (self.frames >= 1.0).then(|| self.game_ms / self.frames)
    }

    /// Share of the stretch, 0 to 1.
    pub fn frac(&self, ms: f32) -> f32 {
        if self.len_ms <= 0.0 { 0.0 } else { (ms / self.len_ms).clamp(0.0, 1.0) }
    }

    /// What one program took, 0 to 1.
    pub fn share_of(&self, name: &str) -> f32 {
        self.frac(self.others.iter().filter(|o| o.name == name).map(|o| o.ms).sum())
    }
}

/// One graphics card at one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuSample {
    /// Percent busy, all programs together.
    pub load: f32,
    pub core_mhz: f32,
    pub mem_mhz: f32,
    pub temp_c: f32,
    pub power_w: f32,
    pub vram_used_mb: f32,
    /// Bits explaining why the clock is below its maximum, see [`throttle`].
    pub throttle: u32,
    pub pcie_gen: u8,
    pub pcie_width: u8,
    pub fan: f32,
}

/// Reasons a graphics card holds its clock back.
pub mod throttle {
    pub const POWER: u32 = 1;
    pub const HEAT: u32 = 2;
    /// Hardware emergency slowdown, for example a power-supply warning.
    pub const HARDWARE: u32 = 4;
    pub const IDLE: u32 = 8;
    pub const APP_LIMIT: u32 = 16;
    pub const VOLTAGE: u32 = 32;
}

/// One second of the recording.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Second {
    /// Seconds since the recording started (end of this second).
    pub t: f64,
    pub b: Breakdown,
    /// Percent of all cores together.
    pub cpu_load: f32,
    /// Busiest single core, percent.
    pub core_max: f32,
    /// Average real clock speed.
    pub cpu_mhz: f32,
    /// 100 = no limit. Lower means heat, power or firmware holds the processor back.
    pub cpu_limit: f32,
    pub cpu_temp_c: f32,
    pub ram_used_mb: f32,
    pub ram_avail_mb: f32,
    /// Memory promised to programs, against the most Windows can promise.
    pub commit_mb: f32,
    pub commit_limit_mb: f32,
    pub game_ram_mb: f32,
    /// Graphics memory of the game that Windows pushed out to normal RAM because the card is full.
    pub vram_spill_mb: f32,
    /// Normal RAM the game shares with the card. Some is always in use.
    pub vram_shared_mb: f32,
    pub game_vram_mb: f32,
    /// Busiest disk, percent of time in use.
    pub disk_busy: f32,
    pub gpus: Vec<GpuSample>,
    /// Who the game's graphics card worked for. None where Windows does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardUse>,
    /// Round trip to your router and to the internet; -1 = no answer.
    pub ping_router_ms: f32,
    pub ping_net_ms: f32,
    pub focused: bool,
}

/// A slow frame, with everything that happened during it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spike {
    /// When it ended, seconds since the recording started.
    pub t: f64,
    pub ms: f32,
    /// What a frame normally took around that time.
    pub normal_ms: f32,
    pub b: Breakdown,
    /// Who the graphics card worked for around that time. Covers a little more than the frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardUse>,
    /// The game handed its frames over in time, but the screen got a new picture this late.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub screen: bool,
    /// Programs that started just before or during it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub started: Vec<String>,
    #[serde(default)]
    pub focus_change: bool,
    #[serde(default)]
    pub mode_change: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GameInfo {
    pub exe: String,
    pub path: String,
    /// Window title when the recording started.
    pub title: String,
    pub pid: u32,
    /// Name of the protection it runs with, empty if none was seen.
    pub anti_cheat: String,
    /// "Direct3D 12", "Vulkan" and so on.
    pub api: String,
    /// Index into [`SystemInfo::gpus`] of the card doing the work.
    pub gpu: Option<usize>,
    pub width: u32,
    pub height: u32,
    /// Index into [`SystemInfo::displays`] of the screen it was shown on.
    #[serde(default)]
    pub display: Option<usize>,
    /// True when the game sits on a spinning hard disk.
    pub on_hdd: bool,
    pub drive: String,
}

impl GameInfo {
    /// What to call it: the title of its window, or the name of its file if the title is no name.
    pub fn name(&self) -> String {
        let mut t = self.title.trim();
        // Engines add themselves to the title: "My Game (64-bit Development PCD3D_SM6)".
        for cut in [" (64-bit", " (32-bit", " - Unity ", " - FPS", " | FPS", " FPS:"] {
            t = t.split(cut).next().unwrap_or(t);
        }
        let t = t.trim_end_matches(['™', '®', ' ']).trim();
        if (2..=44).contains(&t.chars().count()) { t.to_string() } else { crate::programs::nice_name(&self.exe) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: String,
    pub vram_mb: f32,
    pub driver: String,
    /// As 2026-12-25.
    #[serde(default)]
    pub driver_date: String,
    pub discrete: bool,
    pub max_core_mhz: f32,
    pub power_limit_w: f32,
    pub pcie_gen_max: u8,
    pub pcie_width_max: u8,
    pub pcie_gen_now: u8,
    pub pcie_width_now: u8,
    pub resizable_bar: Option<bool>,
    /// Is a screen plugged into it?
    pub has_display: bool,
    pub slow_temp_c: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: f32,
    /// Fastest rate the screen offers at this resolution.
    pub max_hz: f32,
    pub primary: bool,
    pub gpu: String,
    /// Windows' own name for it, like DISPLAY1 with a prefix.
    #[serde(default)]
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SystemInfo {
    pub cpu: String,
    pub cores: u32,
    pub threads: u32,
    pub base_mhz: f32,
    pub ram_gb: f32,
    pub ram_sticks: u32,
    pub ram_channels: u32,
    pub ram_mhz: f32,
    pub ram_rated_mhz: f32,
    pub ram_type: String,
    pub board: String,
    #[serde(default)]
    pub bios: String,
    #[serde(default)]
    pub laptop: bool,
    pub windows: String,
    pub build: u32,
    pub gpus: Vec<GpuInfo>,
    pub displays: Vec<DisplayInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    ProgramStarted,
    ProgramClosed,
    FocusLost,
    FocusGained,
    ModeChanged,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub t: f64,
    pub kind: EventKind,
    pub text: String,
}

/// Gap in the data a game receives from its server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NetGap {
    pub t: f64,
    pub ms: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NetInfo {
    /// Data packets received by the game per second.
    pub packets_per_s: f32,
    /// Typical time between packets.
    pub normal_gap_ms: f32,
    pub gaps: Vec<NetGap>,
    pub kbit_in: f32,
    pub kbit_out: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub format: u32,
    pub app: String,
    /// Unix time of the start, in seconds.
    pub started: i64,
    pub seconds: f64,
    pub game: GameInfo,
    pub system: SystemInfo,
    pub frames: Vec<Frame>,
    pub timeline: Vec<Second>,
    pub spikes: Vec<Spike>,
    /// The same measurements taken on ordinary frames, to compare the spikes with.
    pub normal: Vec<Breakdown>,
    /// Totals over the whole recording.
    pub total: Breakdown,
    /// Modules worth mentioning that were loaded inside the game (overlays, upscalers).
    pub loaded: Vec<String>,
    pub events: Vec<Event>,
    /// Moments the player pressed the "that felt bad" key.
    pub marks: Vec<f64>,
    pub net: NetInfo,
    /// Programs that held the most RAM, in megabytes.
    #[serde(default)]
    pub ram_users: Vec<Share>,
    /// What the less known programs in here call themselves, by file name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<String, String>,
    /// Measurements Windows had to throw away because the PC was too busy.
    pub lost: u64,
    /// Percent of all cores this app used while recording.
    pub own_cpu: f32,
    /// Free text the player adds, for telling recordings apart.
    #[serde(default)]
    pub note: String,
}

impl Recording {
    /// False for a damaged or made up file: times that run backwards, or numbers that are none.
    pub fn makes_sense(&self) -> bool {
        let fine = |v: f64| v.is_finite() && v.abs() < 1e8;
        fine(self.seconds)
            && self.frames.iter().all(|f| fine(f.t) && [f.ms, f.present_ms, f.gpu_ms, f.shown_ms, f.latency_ms].iter().all(|v| fine(*v as f64)))
            && self.frames.is_sorted_by(|a, b| a.t <= b.t)
            && self.timeline.iter().all(|s| fine(s.t))
            && self.spikes.iter().all(|s| fine(s.t))
            && self.marks.iter().all(|m| fine(*m))
    }

    /// Every other program that is mentioned somewhere.
    pub fn programs(&self) -> BTreeSet<&str> {
        let parts = self.spikes.iter().map(|s| &s.b).chain(self.timeline.iter().map(|s| &s.b)).chain([&self.total]);
        let mut v: BTreeSet<&str> = parts.flat_map(|b| [&b.others, &b.gpu_others, &b.disk_others, &b.trail.others]).flatten().map(|s| s.name.as_str()).collect();
        let cards = self.spikes.iter().filter_map(|s| s.card.as_ref()).chain(self.timeline.iter().filter_map(|s| s.card.as_ref()));
        v.extend(cards.flat_map(|c| &c.others).chain(&self.ram_users).map(|s| s.name.as_str()));
        v.extend(self.spikes.iter().flat_map(|s| &s.started).map(|s| s.as_str()));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_files_are_noticed() {
        let f = |t, ms| Frame { t, ms, ..Default::default() };
        let r = |frames| Recording { seconds: 1.0, frames, ..Default::default() };
        assert!(r(vec![f(0.1, 10.0), f(0.2, 10.0)]).makes_sense());
        assert!(!r(vec![f(0.2, 10.0), f(0.1, 10.0)]).makes_sense());
        assert!(!r(vec![f(0.1, f32::INFINITY)]).makes_sense());
        assert!(!Recording { seconds: f64::NAN, ..Default::default() }.makes_sense());
    }

    #[test]
    fn names_of_games() {
        let n = |title: &str| GameInfo { exe: "game.exe".into(), title: title.into(), ..Default::default() }.name();
        assert_eq!(n("Space Miner (64-bit Development PCD3D_SM6) "), "Space Miner");
        assert_eq!(n("ELDEN RING™"), "ELDEN RING");
        assert_eq!(n(""), "game");
        assert_eq!(n(&"long ".repeat(20)), "game");
        assert_eq!(n("原神"), "原神");
    }
}
