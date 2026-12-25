//! What is kept between two starts: settings and recordings, in `%LOCALAPPDATA%\FrameDoctor`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use fd_core::model::Recording;
use fd_core::prep::{Before, Choice};
use fd_core::report::{Report, Severity};
use fd_win::desk::Combo;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Look {
    #[default]
    Dark,
    Light,
    /// The same as Windows.
    Windows,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub look: Look,
    /// How long to record, in seconds. 0 = until stopped.
    pub length: u32,
    pub start_key: Option<Combo>,
    pub mark_key: Option<Combo>,
    pub sounds: bool,
    /// Test the connection while recording.
    pub ping: bool,
    /// Put everything back once the game is closed.
    pub auto_undo: bool,
    pub fast_plan: bool,
    pub pause_services: bool,
    pub free_memory: bool,
    pub empty_cache: bool,
    /// What the player chose for a program the last time.
    pub choices: BTreeMap<String, Choice>,
    /// Settings changed from the check-up, with what they were before.
    pub changed: Vec<Before>,
}

impl Default for Settings {
    fn default() -> Self {
        const F10: u16 = 0x79;
        Settings {
            look: Look::Dark,
            length: 120,
            start_key: Some(Combo { ctrl: true, shift: true, key: F10, ..Default::default() }),
            mark_key: Some(Combo { ctrl: true, shift: true, key: F10 + 1, ..Default::default() }),
            sounds: true,
            ping: true,
            auto_undo: true,
            fast_plan: true,
            pause_services: true,
            free_memory: true,
            empty_cache: false,
            choices: BTreeMap::new(),
            changed: Vec::new(),
        }
    }
}

/// Writes next to the file first: a crash in between must not leave half a file.
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let new = path.with_extension("new");
    std::fs::write(&new, bytes).and_then(|_| std::fs::rename(&new, path)).map_err(|e| e.to_string())
}

impl Settings {
    pub fn load(folder: &Path) -> Settings {
        std::fs::read_to_string(folder.join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self, folder: &Path) {
        let _ = write(&folder.join("settings.json"), &serde_json::to_vec_pretty(self).unwrap_or_default());
    }
}

/// One line of the history.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub file: String,
    pub started: i64,
    pub seconds: f32,
    pub exe: String,
    pub name: String,
    pub fps: f32,
    pub low1: f32,
    pub stutters: u32,
    pub headline: String,
    pub severity: Severity,
    #[serde(default)]
    pub note: String,
}

impl Item {
    pub fn of(r: &Recording, rep: &Report, file: String) -> Item {
        Item {
            file,
            started: r.started,
            seconds: r.seconds as f32,
            exe: r.game.exe.clone(),
            name: r.game.name(),
            fps: rep.stats.fps,
            low1: rep.stats.low1,
            stutters: rep.stutters.len() as u32,
            headline: rep.headline.clone(),
            severity: rep.severity,
            note: r.note.clone(),
        }
    }
}

const ENDING: &str = "fdrec";

/// All recordings of the player, newest first.
pub struct Library {
    folder: PathBuf,
    pub items: Vec<Item>,
}

pub fn pack(r: &Recording) -> Result<Vec<u8>, String> {
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    serde_json::to_writer(&mut z, r).map_err(|e| e.to_string())?;
    z.finish().map_err(|e| e.to_string())
}

/// Reads a recording, packed or as plain text.
pub fn read(path: &Path) -> Result<Recording, String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut text = Vec::new();
    let b = if b.starts_with(&[0x1f, 0x8b]) {
        // An hour at 500 FPS is about 100 MB. A file that wants far more is not one of ours.
        flate2::read::GzDecoder::new(&b[..]).take(1 << 30).read_to_end(&mut text).map_err(|_| DAMAGED.to_string())?;
        &text
    } else {
        &b
    };
    serde_json::from_slice(b).map_err(|_| DAMAGED.to_string())
}

pub const DAMAGED: &str = "the file is damaged, or it is not from Frame Doctor";

impl Library {
    pub fn open(folder: PathBuf) -> Library {
        let mut items: Vec<Item> =
            std::fs::read_to_string(folder.join("index.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        items.retain(|i| folder.join(&i.file).is_file());
        // Files that were copied here, or an index that got lost.
        let mut new = false;
        for f in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            if name.ends_with(ENDING)
                && !items.iter().any(|i| i.file == name)
                && let Ok(r) = read(&f.path())
            {
                let rep = fd_core::report::diagnose(&r);
                items.push(Item::of(&r, &rep, name));
                new = true;
            }
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.started));
        let l = Library { folder, items };
        if new {
            l.save();
        }
        l
    }

    fn save(&self) {
        let _ = write(&self.folder.join("index.json"), &serde_json::to_vec_pretty(&self.items).unwrap_or_default());
    }

    pub fn path(&self, i: &Item) -> PathBuf {
        self.folder.join(&i.file)
    }

    pub fn add(&mut self, r: &Recording, rep: &Report) -> Result<Item, String> {
        let exe = r.game.exe.rsplit_once('.').map_or(r.game.exe.as_str(), |e| e.0);
        let exe: String = exe.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(40).collect();
        let mut file = format!("{}-{exe}.{ENDING}", r.started);
        let mut n = 2;
        while self.folder.join(&file).exists() {
            file = format!("{}-{exe}-{n}.{ENDING}", r.started);
            n += 1;
        }
        write(&self.folder.join(&file), &pack(r)?)?;
        let i = Item::of(r, rep, file);
        self.items.insert(0, i.clone());
        self.items.sort_by_key(|i| std::cmp::Reverse(i.started));
        self.save();
        Ok(i)
    }

    /// This very recording, if it is here already.
    pub fn same(&self, r: &Recording) -> Option<&Item> {
        self.items.iter().find(|i| i.started == r.started && i.exe == r.game.exe && (i.seconds - r.seconds as f32).abs() < 0.01)
    }

    pub fn load(&self, i: &Item) -> Result<Recording, String> {
        read(&self.path(i))
    }

    pub fn delete(&mut self, file: &str) {
        let _ = std::fs::remove_file(self.folder.join(file));
        self.items.retain(|i| i.file != file);
        self.save();
    }

    pub fn note(&mut self, file: &str, note: &str) {
        if let Some(i) = self.items.iter_mut().find(|i| i.file == file) {
            i.note = note.to_string();
            self.save();
        }
    }

    /// The recording of the same game made before this one.
    pub fn before(&self, i: &Item) -> Option<&Item> {
        self.items.iter().filter(|x| x.exe.eq_ignore_ascii_case(&i.exe) && x.started < i.started && x.fps > 0.0).max_by_key(|x| x.started)
    }
}

/// Saves an image as a PNG file.
#[cfg(debug_assertions)]
pub fn save_png(path: &Path, img: &egui::ColorImage) -> Result<(), String> {
    use std::io::Write;
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, img.width() as u32, img.height() as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
    e.write_header().and_then(|mut w| w.write_image_data(&bytes)).map_err(|e| e.to_string())?;
    std::fs::File::create(path).and_then(|mut f| f.write_all(&out)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn rec(started: i64) -> Recording {
        let mut r = Recording { started, seconds: 3.0, ..Default::default() };
        r.game.exe = "My Game.exe".into();
        r.frames = (0..300).map(|i| fd_core::model::Frame { t: i as f64 * 0.25, ms: 10.0, ..Default::default() }).collect();
        r
    }

    #[test]
    fn recordings_come_back_as_they_were() {
        let d = folder("lib");
        let mut l = Library::open(d.clone());
        let rep = fd_core::report::diagnose(&rec(100));
        let a = l.add(&rec(100), &rep).unwrap();
        let b = l.add(&rec(200), &rep).unwrap();
        let c = l.add(&rec(200), &rep).unwrap();
        assert_ne!(b.file, c.file);
        assert_eq!(l.load(&a).unwrap(), rec(100));
        assert_eq!(l.before(&b).unwrap().file, a.file);
        assert_eq!(l.same(&rec(100)).unwrap().file, a.file);
        assert!(l.same(&rec(300)).is_none());
        // A lost index is made again from the files.
        std::fs::remove_file(d.join("index.json")).unwrap();
        let mut l = Library::open(d.clone());
        assert_eq!(l.items.len(), 3);
        assert_eq!(l.items[2].started, 100);
        l.delete(&a.file);
        assert_eq!(Library::open(d.clone()).items.len(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn settings_survive() {
        let d = folder("set");
        assert_eq!(Settings::load(&d), Settings::default());
        let mut s = Settings { length: 300, look: Look::Light, ..Default::default() };
        s.choices.insert("x.exe".into(), Choice::Close);
        s.save(&d);
        assert_eq!(Settings::load(&d), s);
        // An older or damaged file still gives usable settings.
        std::fs::write(d.join("settings.json"), r#"{"length": 60}"#).unwrap();
        assert_eq!(Settings::load(&d), Settings { length: 60, ..Default::default() });
        std::fs::write(d.join("settings.json"), [0u8; 40]).unwrap();
        assert_eq!(Settings::load(&d), Settings::default());
        let _ = std::fs::remove_dir_all(d);
    }
}
