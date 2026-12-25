//! Takes pictures of the pages with given recordings, to check how they look. Only in test builds.
//!
//! `FrameDoctor --shot <page> <out.png> [--rec file] [--light] [--size WxH] [--scroll n]
//! [--hover x,y] [--click x,y] [--drag x,y,x,y] [--unfold] [--data folder]`

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use fd_core::report::diagnose;

use crate::app::{App, Page};
use crate::engine::{Engine, Game, News, Now, Phase, State};
use crate::jobs::{Done, Jobs};
use crate::store::{self, Item, Look};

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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Frame Doctor picture")
            .with_inner_size([size[0], size[1]])
            .with_position([-20_000.0, -20_000.0])
            .with_active(false)
            .with_taskbar(false)
            .with_decorations(false),
        ..Default::default()
    };
    let _ = eframe::run_native("Frame Doctor picture", options, Box::new(move |cc| Ok(Box::new(Shot::new(&cc.egui_ctx, &args, &page, out)))));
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
            "recording" => {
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
            "prep" => Page::Prep,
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
        if page == "checkup" || page == "prep" {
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
            Done::Checkup(Box::new((s, fd_core::checkup::judge(&f))))
        }
        _ => Done::Programs(fd_win::prep::candidates(&[])),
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
            let out = self.out.clone();
            let c = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |i: std::sync::Arc<egui::ColorImage>| {
                if let Err(e) = store::save_png(std::path::Path::new(&out), &i) {
                    eprintln!("{e}");
                }
                c.send_viewport_cmd(egui::ViewportCommand::Close);
            })));
        }
        ctx.request_repaint();
    }

    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        // The real pointer must not get into the picture.
        raw.events.retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerGone | Event::PointerButton { .. } | Event::MouseWheel { .. }));
        raw.events.extend(self.script.iter().filter(|s| s.0 == self.frame).map(|s| s.1.clone()));
    }

    fn clear_color(&self, v: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(v)
    }
}
