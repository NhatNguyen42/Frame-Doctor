//! Takes pictures of the pages with given recordings, to check how they look. Only in test builds.
//!
//! `FrameDoctor --shot <page> <out.png> [--rec file] [--light] [--size WxH] [--scroll n]
//! [--hover x,y] [--click x,y] [--drag x,y,x,y] [--key Tab] [--unfold] [--data folder]`

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use fd_core::report::diagnose;

use crate::app::{App, Page};
use crate::engine::{Engine, Game, News, Now, Phase, State};
use crate::jobs::{Done, Jobs};
use crate::store::{self, Item, Look};

/// Writes all three kinds of files: `FrameDoctor --export <recording.json> <folder>`
pub fn export(args: &[String]) {
    let rec: fd_core::model::Recording = serde_json::from_str(&std::fs::read_to_string(&args[0]).unwrap()).unwrap();
    let rep = fd_core::report::diagnose(&rec);
    for w in [crate::export::What::Page, crate::export::What::Table, crate::export::What::Data] {
        crate::export::save_in(std::path::Path::new(&args[1]), w, &rec, &rep).unwrap();
    }
}

/// The real thing without anybody at the keyboard: records a program that is already running and
/// takes a picture of the report. `FrameDoctor --drive <pid> <seconds> <out.png> --data folder`
struct Drive {
    app: App,
    pid: u32,
    out: String,
    step: u8,
    began: std::time::Instant,
}

pub fn drive(args: &[String]) {
    let get = |i: usize| args.get(i).cloned().unwrap_or_default();
    let (pid, seconds, out) = (get(0).parse().unwrap_or(0), get(1).parse().unwrap_or(10), get(2));
    let folder = value(args, "--data").map_or_else(|| std::env::temp_dir().join("fd-drive"), PathBuf::from);
    let _ = eframe::run_native(
        "Frame Doctor picture",
        window([1180.0, 1400.0]),
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let (tx, news) = channel::<News>();
            let wake = move || ctx.request_repaint();
            let engine = Engine::start(tx.clone(), wake.clone());
            let mut app = App::with(&cc.egui_ctx, folder.clone(), engine, Jobs::new(tx, wake, &folder), news, fd_win::util::is_elevated());
            (app.set.length, app.set.sounds) = (seconds, false);
            app.asks_first = false;
            Ok(Box::new(Drive { app, pid, out, step: 0, began: std::time::Instant::now() }))
        }),
    );
    crate::engine::finish();
}

impl eframe::App for Drive {
    fn logic(&mut self, ctx: &egui::Context, f: &mut eframe::Frame) {
        self.app.logic(ctx, f);
        let s = self.app.engine.state.lock().unwrap().clone();
        let at = self.began.elapsed().as_secs_f32();
        match self.step {
            0 if s.programs.iter().any(|g| g.pid == self.pid && g.fps > 1.0) => {
                println!("{at:.1} s: seen with {:?}", s.programs.iter().map(|g| format!("{} {:.0} FPS, {}", g.name, g.fps, g.score)).collect::<Vec<_>>());
                self.app.engine.ask(crate::engine::Ask::Choose(Some(self.pid)));
                self.step = 1;
            }
            1 if s.game.as_ref().is_some_and(|g| g.pid == self.pid) => {
                self.app.engine.ask(crate::engine::Ask::Toggle);
                self.step = 2;
            }
            2 if s.phase == Phase::Recording => {
                println!("{at:.1} s: recording");
                self.step = 3;
            }
            3 if self.app.open.is_some() => {
                let o = self.app.open.as_ref().unwrap();
                println!("{at:.1} s: {} | {} frames, own processor use {:.2}%, {} events lost", o.rep.headline, o.rep.stats.frames, o.rec.own_cpu, o.rec.lost);
                println!("names: {:?}", o.rec.names);
                self.step = 4;
            }
            4 => {
                self.step = 5;
                picture(ctx, &self.out);
            }
            _ if at > 45.0 => {
                println!("gave up in step {} with {:?}", self.step, s.problem);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }

    fn ui(&mut self, ui: &mut egui::Ui, f: &mut eframe::Frame) {
        self.app.ui(ui, f);
        if self.step >= 4 {
            ui.ctx().request_repaint();
        }
    }
}

/// Saves what the window shows and closes it.
fn picture(ctx: &egui::Context, out: &str) {
    let (out, c) = (out.to_string(), ctx.clone());
    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |i: std::sync::Arc<egui::ColorImage>| {
        if let Err(e) = store::save_png(std::path::Path::new(&out), &i) {
            println!("{e}");
        }
        c.send_viewport_cmd(egui::ViewportCommand::Close);
    })));
}

/// A window that nobody sees and that takes no focus.
fn window(size: [f32; 2]) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Frame Doctor picture")
            .with_inner_size(size)
            .with_position([-20_000.0, -20_000.0])
            .with_active(false)
            .with_taskbar(false)
            .with_decorations(false),
        ..Default::default()
    }
}

struct Shot {
    app: App,
    out: String,
    frame: u32,
    script: Vec<(u32, Event)>,
    asked: bool,
    last: u32,
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn numbers(s: &str) -> Vec<f32> {
    s.split([',', 'x']).filter_map(|x| x.parse().ok()).collect()
}

pub fn take(args: &[String]) {
    let page = args.first().cloned().unwrap_or_default();
    let out = args.get(1).cloned().unwrap_or("shot.png".into());
    let size = value(args, "--size").map(|s| numbers(&s)).unwrap_or(vec![1180.0, 800.0]);
    let args = args.to_vec();
    let _ = eframe::run_native("Frame Doctor picture", window([size[0], size[1]]), Box::new(move |cc| Ok(Box::new(Shot::new(&cc.egui_ctx, &args, &page, out)))));
}

impl Shot {
    fn new(ctx: &egui::Context, args: &[String], page: &str, out: String) -> Shot {
        let folder = value(args, "--data").map_or_else(|| std::env::temp_dir().join("fd-shots"), PathBuf::from);
        let (tx, news) = channel::<News>();
        let recs: Vec<PathBuf> = args.iter().enumerate().filter(|(i, _)| *i > 0 && args[i - 1] == "--rec").map(|(_, a)| PathBuf::from(a)).collect();
        let first = recs.first().and_then(|p| store::read(p).ok());
        let mut state = State { phase: Phase::Watching, ..Default::default() };
        let game = Game { pid: 1, exe: "eldenring.exe".into(), name: "ELDEN RING".into(), fps: 58.0, front: false, score: 90, ..Default::default() };
        match page {
            "home" => {}
            "home-game" => {
                state.game = Some(game.clone());
                state.programs = vec![game, Game { pid: 2, exe: "chrome.exe".into(), name: "Google Chrome".into(), fps: 24.0, ..Default::default() }];
            }
            "armed" => {
                state.phase = Phase::Armed;
                state.game = Some(game);
            }
            "recording" | "closing" => {
                state.phase = Phase::Recording;
                state.game = Some(game);
                let r = first.clone().unwrap_or_default();
                let recent = r.frames.iter().filter(|f| f.t < 6.0).map(|f| (f.t + 65.0, f.ms)).collect();
                state.now = Now { seconds: 71.0, length: 120.0, frames: 8123, slow: 7, marks: 1, recent, second: r.timeline.first().cloned() };
            }
            "working" => state.phase = Phase::Working,
            _ => {}
        }
        let jobs = Jobs::new(tx.clone(), || {}, &folder);
        let mut app = App::with(ctx, folder, Engine::asleep(state), jobs, news, !args.iter().any(|a| a == "--no-admin"));
        app.set.look = if args.iter().any(|a| a == "--light") { Look::Light } else { Look::Dark };
        app.asks_first = false;
        app.leaving = page == "closing";
        for p in &recs {
            if let Ok(r) = store::read(p) {
                let rep = diagnose(&r);
                if !app.lib.items.iter().any(|i| i.started == r.started && i.exe == r.game.exe) {
                    let _ = app.lib.add(&r, &rep);
                }
            }
        }
        app.page = match page {
            "report" => Page::Report,
            "checkup" => Page::Checkup,
            "prep" | "stubborn" => Page::Prep,
            "history" | "compare" => Page::History,
            "settings" => Page::Settings,
            _ => Page::Home,
        };
        if page == "report"
            && let Some(r) = first
        {
            let rep = diagnose(&r);
            let i = Item::of(&r, &rep, String::new());
            let before = app.lib.before(&i).cloned().filter(|b| b.started != i.started);
            app.open = Some(crate::pages::report::Open::new(i, r, rep, before));
        }
        if args.iter().any(|a| a == "--unfold") {
            if let Some(o) = &mut app.open {
                o.unfold();
            }
            app.checkup.unfold();
        }
        let mut wait = 12;
        if page == "compare" {
            let v: Vec<String> = app.lib.items.iter().take(2).map(|i| i.file.clone()).collect();
            app.history.pick(&v);
            crate::pages::history::start_compare(&mut app);
        }
        if page == "checkup" || page == "prep" || page == "stubborn" {
            fake(page, &tx);
            wait = 14;
        }
        let mut script = Vec::new();
        let at = |v: &[f32]| pos2(v[0], v[1]);
        let mut f = 4;
        let press = |p: Pos2, pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for (i, a) in args.iter().enumerate() {
            let v = args.get(i + 1).map(|s| numbers(s)).unwrap_or_default();
            match a.as_str() {
                "--scroll" => {
                    script.push((f, Event::PointerMoved(pos2(size_of_page(args).0 / 2.0 + 100.0, 400.0))));
                    script.push((f + 1, Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -v[0]), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Modifiers::NONE }));
                    f += 16;
                }
                "--hover" => {
                    script.push((f, Event::PointerMoved(at(&v))));
                    script.push((f + 2, Event::PointerMoved(at(&v) + vec2(1.0, 0.0))));
                    f += 30;
                }
                "--click" => {
                    script.push((f, Event::PointerMoved(at(&v))));
                    script.push((f + 2, press(at(&v), true)));
                    script.push((f + 3, press(at(&v), false)));
                    f += 14;
                }
                "--key" => {
                    let key = args.get(i + 1).and_then(|k| egui::Key::from_name(k)).unwrap_or(egui::Key::Tab);
                    for pressed in [true, false] {
                        script.push((f, Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }));
                        f += 2;
                    }
                }
                "--drag" => {
                    let b = pos2(v[2], v[3]);
                    script.push((f, Event::PointerMoved(at(&v))));
                    script.push((f + 2, press(at(&v), true)));
                    script.push((f + 4, Event::PointerMoved(at(&v).lerp(b, 0.5))));
                    script.push((f + 6, Event::PointerMoved(b)));
                    script.push((f + 8, press(b, false)));
                    f += 16;
                }
                _ => {}
            }
        }
        Shot { app, out, frame: 0, script, asked: false, last: f + wait }
    }
}

fn size_of_page(args: &[String]) -> (f32, f32) {
    let v = value(args, "--size").map(|s| numbers(&s)).unwrap_or(vec![1180.0, 800.0]);
    (v[0], v[1])
}

/// Real findings of this PC, read before the picture is taken.
fn fake(page: &str, tx: &Sender<News>) {
    let d = match page {
        "checkup" => {
            let s = fd_win::system::read();
            let f = fd_win::facts::read(&s);
            Done::Checkup(Box::new((s, fd_core::checkup::judge(&f, &fd_win::util::local_time))))
        }
        _ => {
            let all = fd_win::prep::candidates(&[]);
            if page == "stubborn"
                && let Some(r) = all.first()
            {
                // Only for the picture: nobody asked this program anything.
                let text = format!("{} did not close", r.name());
                let _ = tx.send(News::Job(Done::Step(crate::jobs::Step { ok: false, text, stubborn: Some(r.clone()) })));
            }
            Done::Programs(all)
        }
    };
    let _ = tx.send(News::Job(d));
}

impl eframe::App for Shot {
    fn logic(&mut self, ctx: &egui::Context, f: &mut eframe::Frame) {
        self.app.logic(ctx, f);
    }

    fn ui(&mut self, ui: &mut egui::Ui, f: &mut eframe::Frame) {
        self.app.ui(ui, f);
        let ctx = ui.ctx().clone();
        self.frame += 1;
        if self.frame >= self.last && !self.asked {
            self.asked = true;
            picture(&ctx, &self.out);
        }
        ctx.request_repaint();
    }

    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        raw.focused = true;
        // The real pointer must not get into the picture.
        raw.events.retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerGone | Event::PointerButton { .. } | Event::MouseWheel { .. }));
        raw.events.extend(self.script.iter().filter(|s| s.0 == self.frame).map(|s| s.1.clone()));
    }

    fn clear_color(&self, v: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(v)
    }
}
