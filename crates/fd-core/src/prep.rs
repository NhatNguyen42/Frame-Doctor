//! Getting the PC ready for a game: which programs may make room for it, and how.

use serde::{Deserialize, Serialize};

use crate::programs::{Closing, Kind, anti_cheat, nice_name, program};
use crate::report::Setting;

/// A program running in the background, with everything it uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Running {
    pub exe: String,
    pub path: String,
    /// Its processes: (id, time of creation). Ids are reused, the pair is not.
    pub pids: Vec<(u32, i64)>,
    /// Share of the whole processor, in percent.
    pub cpu: f32,
    pub ram_mb: f32,
    pub vram_mb: f32,
    /// Titles of its windows.
    pub windows: Vec<String>,
}

/// What to do with a program while the game runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Choice {
    #[default]
    Keep,
    /// It stays open, but only gets what the game leaves over.
    Slow,
    Close,
}

impl Running {
    pub fn name(&self) -> String {
        nice_name(&self.exe)
    }

    pub fn kind(&self) -> Option<Kind> {
        program(&self.exe).map(|k| k.kind)
    }

    /// May the player choose something for it at all?
    pub fn closing(&self, windows_dir: &str) -> Closing {
        if anti_cheat(&self.exe).is_some() {
            return Closing::Never;
        }
        if let Some(k) = program(&self.exe) {
            return k.closing;
        }
        let p = self.path.to_ascii_lowercase();
        let w = windows_dir.to_ascii_lowercase();
        // Parts of Windows and of drivers. Programs whose file cannot be named are left alone too.
        if p.is_empty() || (p.starts_with(&w) && p.as_bytes().get(w.len()) == Some(&b'\\')) || p.contains(r"\driverstore\") {
            return Closing::Never;
        }
        Closing::Ask
    }

    /// Does it use enough to be worth a line?
    pub fn matters(&self) -> bool {
        self.cpu >= 0.3 || self.ram_mb >= 120.0 || self.vram_mb >= 100.0
    }

    /// What the app would do by itself.
    pub fn advice(&self, windows_dir: &str) -> Choice {
        match self.closing(windows_dir) {
            Closing::Never => Choice::Keep,
            Closing::Suggest if self.matters() => Choice::Close,
            // Voice chat, music and recording must not stumble. Everything else can wait for the game.
            _ if matches!(self.kind(), Some(Kind::Chat | Kind::Music | Kind::Capture | Kind::Tool | Kind::Launcher)) => Choice::Keep,
            _ if self.cpu >= 1.5 => Choice::Slow,
            _ => Choice::Keep,
        }
    }

    /// "1.2 GB RAM, 3% processor"
    pub fn uses(&self) -> String {
        let size = |mb: f32| if mb < 1000.0 { format!("{mb:.0} MB") } else { format!("{:.1} GB", mb / 1024.0) };
        let mut v = vec![format!("{} RAM", size(self.ram_mb))];
        if self.cpu >= 0.1 {
            v.push(format!("{:.*}% processor", if self.cpu < 1.0 { 1 } else { 0 }, self.cpu));
        }
        if self.vram_mb >= 50.0 {
            v.push(format!("{} graphics memory", size(self.vram_mb)));
        }
        v.join(", ")
    }
}

/// Starting a program with these words makes the running one end by itself.
pub fn exit_words(exe: &str) -> Option<&'static str> {
    match exe.to_ascii_lowercase().as_str() {
        "steam.exe" => Some("-shutdown"),
        "onedrive.exe" => Some("/shutdown"),
        _ => None,
    }
}

/// Windows services that work in the background and can rest during a game: (name, label).
pub const SERVICES: [(&str, &str); 5] = [
    ("WSearch", "Windows Search indexing"),
    ("SysMain", "App preloading"),
    ("DoSvc", "Sharing of Windows updates"),
    ("BITS", "Background downloads"),
    ("wuauserv", "Windows Update"),
];

/// Everything that was changed for a game, so that it can be put back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    /// Unix time of the start.
    pub since: i64,
    pub closed: Vec<Reopen>,
    pub slowed: Vec<Slowed>,
    /// Power plan that was active before.
    pub plan: Option<String>,
    pub services: Vec<String>,
}

/// How to start a closed program again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reopen {
    pub exe: String,
    pub path: String,
    /// Everything after the program file on its command line.
    pub args: String,
    /// Name of an app from the Microsoft Store; those cannot be started by their file.
    pub store: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Slowed {
    pub exe: String,
    pub pid: u32,
    pub created: i64,
    /// Its priority class before.
    pub priority: u32,
}

/// A setting that was changed from the check-up, with what it was before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Before {
    pub setting: Setting,
    pub value: String,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.closed.is_empty() && self.slowed.is_empty() && self.plan.is_none() && self.services.is_empty()
    }

    /// "3 programs closed, 1 slowed down, power plan changed"
    pub fn summary(&self) -> String {
        let mut v = Vec::new();
        let n = self.closed.len();
        if n > 0 {
            v.push(format!("{n} program{} closed", if n == 1 { "" } else { "s" }));
        }
        let mut s: Vec<&str> = self.slowed.iter().map(|x| x.exe.as_str()).collect();
        s.sort_unstable();
        s.dedup();
        if !s.is_empty() {
            v.push(format!("{} slowed down", s.len()));
        }
        if self.plan.is_some() {
            v.push("power plan changed".into());
        }
        if !self.services.is_empty() {
            v.push(format!("{} Windows service{} paused", self.services.len(), if self.services.len() == 1 { "" } else { "s" }));
        }
        v.join(", ")
    }
}

/// Splits a command line into the program file and the rest.
pub fn split_command(cmd: &str) -> (&str, &str) {
    let c = cmd.trim();
    if let Some(r) = c.strip_prefix('"') {
        return match r.find('"') {
            Some(i) => (&r[..i], r[i + 1..].trim()),
            None => (r, ""),
        };
    }
    match c.to_ascii_lowercase().find(".exe") {
        Some(i) => (&c[..i + 4], c[i + 4..].trim()),
        None => c.split_once(' ').map_or((c, ""), |(a, b)| (a, b.trim())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(exe: &str, path: &str, cpu: f32, ram_mb: f32) -> Running {
        Running { exe: exe.into(), path: path.into(), cpu, ram_mb, ..Default::default() }
    }

    #[test]
    fn what_may_be_touched() {
        let w = r"C:\Windows";
        let c = |exe: &str, path: &str| p(exe, path, 5.0, 500.0).closing(w);
        assert_eq!(c("chrome.exe", r"C:\Program Files\Google\Chrome\chrome.exe"), Closing::Suggest);
        assert_eq!(c("vgc.exe", r"C:\Program Files\Riot Vanguard\vgc.exe"), Closing::Never);
        assert_eq!(c("MsMpEng.exe", r"C:\ProgramData\x\MsMpEng.exe"), Closing::Never);
        assert_eq!(c("thing.exe", r"c:\WINDOWS\System32\thing.exe"), Closing::Never);
        assert_eq!(c("thing.exe", r"C:\WindowsApps\thing.exe"), Closing::Ask);
        assert_eq!(c("thing.exe", ""), Closing::Never);
        assert_eq!(c("mytool.exe", r"D:\Tools\mytool.exe"), Closing::Ask);
    }

    #[test]
    fn what_the_app_suggests() {
        let w = r"C:\Windows";
        let a = |exe: &str, cpu: f32, ram: f32| p(exe, r"D:\x\y.exe", cpu, ram).advice(w);
        assert_eq!(a("firefox.exe", 0.0, 900.0), Choice::Close);
        assert_eq!(a("firefox.exe", 0.0, 20.0), Choice::Keep);
        assert_eq!(a("discord.exe", 9.0, 900.0), Choice::Keep);
        assert_eq!(a("obs64.exe", 9.0, 900.0), Choice::Keep);
        assert_eq!(a("blender.exe", 40.0, 9000.0), Choice::Slow);
        assert_eq!(a("unknown.exe", 0.2, 900.0), Choice::Keep);
        assert_eq!(a("unknown.exe", 4.0, 90.0), Choice::Slow);
        assert_eq!(a("dwm.exe", 40.0, 9000.0), Choice::Keep);
    }

    #[test]
    fn texts() {
        assert_eq!(p("a.exe", "", 0.04, 90.0).uses(), "90 MB RAM");
        assert_eq!(p("a.exe", "", 0.44, 2048.0).uses(), "2.0 GB RAM, 0.4% processor");
        let c = Changes { closed: vec![Reopen::default()], services: vec!["a".into(), "b".into()], ..Default::default() };
        assert_eq!(c.summary(), "1 program closed, 2 Windows services paused");
        assert!(Changes::default().is_empty());
    }

    #[test]
    fn command_lines() {
        assert_eq!(split_command(r#""C:\a b\x.exe" --min "y z""#), (r"C:\a b\x.exe", r#"--min "y z""#));
        assert_eq!(split_command(r"C:\a b\x.EXE -s"), (r"C:\a b\x.EXE", "-s"));
        assert_eq!(split_command("x"), ("x", ""));
        assert_eq!(split_command(""), ("", ""));
    }
}
