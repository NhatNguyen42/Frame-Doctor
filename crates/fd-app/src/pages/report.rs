//! A finished recording: what held the game back, what to do, and the measurements behind it.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use egui::{Align, Layout, Sense, Ui, vec2};
use fd_core::limits::{CapKind, Limit};
use fd_core::model::{Recording, Second, SystemInfo, Trail};
use fd_core::programs::nice_name;
use fd_core::report::{Action, Finding, Report, Severity, cause_label, short_card};
use fd_win::util::local_time;

use crate::app::{App, Page};
use crate::chart::{self, Line, View};
use crate::export;
use crate::pages::history;
use crate::parts::{self, Kind, badge, body, button, button_sized, card, card_with, clock, columns, icon, length, ms, page, section, severity_look, sign, small, strong, txt};
use crate::store::Item;
use crate::theme::t;

pub struct Open {
    pub item: Item,
    pub rec: Recording,
    pub rep: Report,
    pub before: Option<Item>,
    pub view: View,
    pub picked: Option<usize>,
    lines: Vec<Line>,
    /// Findings whose details were opened or closed by hand.
    turned: BTreeSet<String>,
    show_lines: bool,
    show_table: bool,
    show_numbers: bool,
    note: String,
    /// Scroll to the chart in the next picture.
    to_chart: bool,
    /// Made on a PC with other parts than this one: which ones.
    elsewhere: Option<String>,
}

/// What a recording's PC has inside, if that is not what is in this one.
fn elsewhere(rec: &Recording) -> Option<String> {
    static HERE: OnceLock<SystemInfo> = OnceLock::new();
    let here = HERE.get_or_init(fd_win::system::read);
    let there = &rec.system;
    let card = rec.game.gpu.and_then(|i| there.gpus.get(i)).map(|g| short_card(&g.name)).unwrap_or_default();
    if there.cpu.is_empty() || (there.cpu == here.cpu && (card.is_empty() || here.gpus.iter().any(|g| short_card(&g.name) == card))) {
        return None;
    }
    Some(if card.is_empty() { there.cpu.clone() } else { format!("{} and {card}", there.cpu) })
}

impl Open {
    pub fn new(item: Item, rec: Recording, rep: Report, before: Option<Item>) -> Open {
        let lines = lines(&rec, &rep);
        // The worst stutter is the most interesting one, so its details are open from the start.
        let picked = (0..rep.stutters.len()).max_by(|a, b| {
            let k = |i: &usize| (rep.stutters[*i].marked, rep.stutters[*i].extra_ms);
            k(a).partial_cmp(&k(b)).unwrap_or(std::cmp::Ordering::Equal)
        });
        Open {
            elsewhere: elsewhere(&rec),
            view: View::new(rec.seconds),
            note: item.note.clone(),
            item,
            rec,
            rep,
            before,
            picked,
            lines,
            turned: BTreeSet::new(),
            show_lines: false,
            show_table: false,
            show_numbers: false,
            to_chart: false,
        }
    }

    #[cfg(debug_assertions)]
    pub fn unfold(&mut self) {
        (self.show_lines, self.show_table, self.show_numbers) = (true, true, true);
    }
}

enum Wish {
    Back,
    Do(Action),
    Save(export::What),
    Note(String),
    Compare,
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let Some(mut o) = app.open.take() else {
        app.page = Page::Home;
        return;
    };
    let mut wish = None;
    o.view.begin(ui.ctx());
    page(ui, "report", |ui| wish = draw(&mut o, ui));
    app.open = Some(o);
    match wish {
        Some(Wish::Back) => app.page = app.from,
        Some(Wish::Do(a)) => app.act(&a),
        Some(Wish::Compare) => {
            let o = app.open.as_ref().unwrap();
            let files: Vec<String> = o.before.iter().map(|b| b.file.clone()).chain([o.item.file.clone()]).collect();
            history::compare_files(app, files);
        }
        Some(Wish::Note(n)) => {
            let o = app.open.as_mut().unwrap();
            o.item.note = n.clone();
            app.lib.note(&o.item.file.clone(), &n);
        }
        Some(Wish::Save(w)) => {
            let o = app.open.as_ref().unwrap();
            match export::save(w, &o.rec, &o.rep) {
                Ok(p) => {
                    let _ = fd_win::desk::show_file(&p);
                    app.note(format!("Saved as {}", p.display()), true);
                }
                Err(e) => app.note(format!("Could not be saved: {e}"), false),
            }
        }
        None => {}
    }
}

fn draw(o: &mut Open, ui: &mut Ui) -> Option<Wish> {
    let t = t();
    let mut wish = None;
    let mut back = false;
    let (day, time) = local_time(o.rec.started);
    parts::ends(
        ui,
        40.0,
        |ui| {
            back = button_sized(ui, Kind::Quiet, sign::BACK, "", 34.0, 15.0).on_hover_text("Back").clicked();
            ui.label(strong(o.rec.game.name(), 24.0));
        },
        |ui| {
            let b = button_sized(ui, Kind::Normal, sign::SAVE, "Save or share", 32.0, 13.5);
            egui::Popup::menu(&b).show(|ui| {
                ui.set_min_width(250.0);
                for (w, text, tip) in [
                    (export::What::Page, "Report as a web page", "One file that opens in every browser. Good for asking others for help."),
                    (export::What::Table, "Frame times as a table (CSV)", "One line per frame, for spreadsheets and other tools."),
                    (export::What::Data, "Everything, for Frame Doctor", "The whole recording. Others can open it on the page Recordings of their Frame Doctor."),
                ] {
                    if ui.button(text).on_hover_text(tip).clicked() {
                        wish = Some(Wish::Save(w));
                        ui.close();
                    }
                }
            });
            if let Some(b) = &o.before
                && button_sized(ui, Kind::Quiet, "", "Compare with the last one", 32.0, 13.5).on_hover_text(before_text(b)).clicked()
            {
                wish = Some(Wish::Compare);
            }
        },
    );
    if back {
        wish = Some(Wish::Back);
    }
    ui.label(small(facts_line(&o.rec, &day, &time)));
    ui.add_space(10.0);

    if let Some(w) = headline(o, ui) {
        wish = Some(w);
    }
    if o.rep.stats.frames == 0 {
        return wish;
    }
    ui.add_space(12.0);
    tiles(o, ui);
    pace(o, ui);
    if let Some(w) = findings(o, ui) {
        wish = Some(w);
    }

    section(ui, "Every frame");
    let r = card(ui, |ui| {
        parts::ends(
            ui,
            26.0,
            |ui| {
                ui.label(txt("Time between frames. Lower and flatter is better. Drag to zoom in, double-click to zoom out.", 13.0, t.ink2));
            },
            |ui| {
                if !o.view.is_whole() && button_sized(ui, Kind::Normal, "", "Show all", 26.0, 13.0).clicked() {
                    o.view.show_all();
                }
            },
        );
        let was = o.picked;
        chart::frames(ui, &mut o.view, &o.rec, &o.rep, &mut o.picked, 260.0);
        if o.rep.stutters.is_empty() {
            ui.label(small("There was no stutter in this recording."));
        } else {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(12.0, 10.0), Sense::hover());
                let c = r.center();
                ui.painter().add(egui::Shape::convex_polygon(vec![c + vec2(-5.0, -4.0), c + vec2(5.0, -4.0), c + vec2(0.0, 5.0)], t.serious, egui::Stroke::NONE));
                ui.label(small("A stutter. Click it to see what happened."));
                if !o.rec.marks.is_empty() {
                    ui.add_space(8.0);
                    ui.label(icon(sign::FLAG, 12.0, t.link));
                    ui.label(small("You pressed the key here."));
                }
                ui.add_space(8.0);
                ui.label(small("The bar below the chart shows what set the pace."));
            });
        }
        let _ = was;
        if let Some(i) = o.picked {
            ui.add_space(10.0);
            moment(o, ui, i);
        }
        ui.min_rect()
    });
    if std::mem::take(&mut o.to_chart) {
        ui.scroll_to_rect(r, Some(Align::Center));
    }

    more(o, ui, &mut wish);
    wish
}

fn before_text(b: &Item) -> String {
    let (day, time) = local_time(b.started);
    format!("{day}, {time}: {:.0} FPS, {} stutters", b.fps, b.stutters)
}

fn facts_line(r: &Recording, day: &str, time: &str) -> String {
    let mut v = vec![format!("{day}, {time}"), format!("{} long", length(r.seconds))];
    if r.game.width > 0 {
        v.push(format!("{} × {}", r.game.width, r.game.height));
    }
    if !r.game.api.is_empty() {
        v.push(r.game.api.clone());
    }
    if let Some(g) = r.game.gpu.and_then(|i| r.system.gpus.get(i)) {
        v.push(short_card(&g.name));
    }
    if !r.game.anti_cheat.is_empty() {
        v.push(format!("protected by {}", r.game.anti_cheat));
    }
    v.join("  ·  ")
}

fn headline(o: &mut Open, ui: &mut Ui) -> Option<Wish> {
    let t = t();
    let mut wish = None;
    let (s, color, _) = severity_look(o.rep.severity);
    let tint = color.gamma_multiply(if t.dark { 0.10 } else { 0.08 });
    let fill = blend(t.card, tint, color, if t.dark { 0.10 } else { 0.07 });
    card_with(ui, 22, fill, |ui| {
        ui.horizontal_top(|ui| {
            ui.label(icon(s, 34.0, color));
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.label(strong(&o.rep.headline, 23.0));
                if !o.rep.summary.is_empty() {
                    ui.label(txt(&o.rep.summary, 15.0, t.ink2));
                }
                // The first thing to do belongs right here.
                if let Some(f) = o.rep.findings.iter().find(|f| f.severity >= Severity::Low)
                    && let Some(x) = f.fixes.first()
                {
                    ui.add_space(6.0);
                    ui.horizontal_top(|ui| {
                        parts::lead(ui, sign::TIP, 16.0, t.link);
                        ui.add(egui::Label::new(txt(format!("First thing to try: {}", x.text), 14.0, t.ink)).wrap());
                    });
                    if let Some(a) = x.action.as_ref().filter(|_| o.elsewhere.is_none()) {
                        ui.add_space(4.0);
                        if button(ui, Kind::Primary, "", action_words(a)).clicked() {
                            wish = Some(Wish::Do(a.clone()));
                        }
                    }
                }
                let other = o.elsewhere.as_ref().map(|e| format!("This was recorded on a PC with other parts: {e}."));
                for n in other.iter().chain(&o.rep.notes) {
                    ui.add_space(4.0);
                    ui.horizontal_top(|ui| {
                        parts::lead(ui, sign::INFO, 13.0, t.ink3);
                        ui.add(egui::Label::new(small(n)).wrap());
                    });
                }
            });
        });
    });
    wish
}

/// A card colour with a touch of another colour in it.
fn blend(base: egui::Color32, _: egui::Color32, c: egui::Color32, k: f32) -> egui::Color32 {
    let m = |a: u8, b: u8| (a as f32 * (1.0 - k) + b as f32 * k).round() as u8;
    egui::Color32::from_rgb(m(base.r(), c.r()), m(base.g(), c.g()), m(base.b(), c.b()))
}

fn tiles(o: &Open, ui: &mut Ui) {
    let s = &o.rep.stats;
    let b = o.before.as_ref();
    let change = |now: f32, then: f32| -> String {
        if then <= 0.0 {
            return String::new();
        }
        let p = (now / then - 1.0) * 100.0;
        if p.abs() < 2.0 { "the same as last time".into() } else { format!("{p:+.0}% since the last time") }
    };
    let hz = fd_core::limits::screen_hz(&o.rec);
    let n = o.rep.stutters.len();
    let per_minute = n as f32 / (s.seconds / 60.0).max(0.1);
    parts::tiles(ui, 4, |ui, i| match i {
        0 => {
            let under = b.map(|b| change(s.fps, b.fps)).filter(|x| !x.is_empty()).unwrap_or_else(|| if hz > 0.0 { format!("your screen shows up to {hz:.0}") } else { String::new() });
            parts::tile(ui, "Average", &format!("{:.0}", s.fps), "FPS", &under, "Pictures per second over the whole recording, without menus you left and loading breaks.");
        }
        1 => {
            let under = b.map(|b| change(s.low1, b.low1)).filter(|x| !x.is_empty()).unwrap_or_else(|| if s.fps > 0.0 { format!("{:.0}% of the average", s.low1 / s.fps * 100.0) } else { String::new() });
            parts::tile(ui, "Slowest moments", &format!("{:.0}", s.low1), "FPS", &under, "The average of the slowest 1% of all frames, often called \"1% low\". The closer to the average, the smoother the game feels.");
        }
        2 => {
            let under = match b {
                Some(b) if b.seconds > 0.0 => {
                    let then = b.stutters as f32 / (b.seconds / 60.0);
                    if (then - per_minute).abs() < 0.5 { "the same as last time".into() } else { format!("{per_minute:.0} a minute, {then:.0} the last time") }
                }
                _ if n == 0 => "smooth from start to end".into(),
                _ => rate(n, s.seconds),
            };
            parts::tile(ui, "Stutters", &n.to_string(), "", &under, "Moments in which a picture came clearly later than the ones before it.");
        }
        _ => {
            let d = s.latency_ms;
            if d > 0.0 {
                let d = if d < 9.95 { format!("{d:.1}") } else { format!("{d:.0}") };
                parts::tile(ui, "Delay to the screen", &d, "ms", if s.direct > 0.5 { "straight to the screen" } else { "through the Windows desktop" }, "From the moment the game hands a picture over until you see it. The time the game itself needs comes on top.");
            } else {
                parts::tile(ui, "Usual frame", &format!("{:.1}", s.median_ms), "ms", "time between two pictures", "");
            }
        }
    });
}

/// A possible frame rate. Far above what any screen shows, the exact number means nothing.
fn reach(fps: f32) -> String {
    if fps > 1000.0 { "more than 1000 FPS".into() } else { format!("about {fps:.0} FPS") }
}

/// How often it stuttered. A few seconds say little about a minute.
pub fn rate(n: usize, seconds: f32) -> String {
    if seconds < 30.0 { format!("in {seconds:.0} seconds") } else { format!("{:.0} a minute", n as f32 / (seconds / 60.0)) }
}

fn pace(o: &Open, ui: &mut Ui) {
    let t = t();
    let l = &o.rep.limits;
    if l.shares.is_empty() {
        return;
    }
    section(ui, "What set the pace");
    card(ui, |ui| {
        chart::pace_bar(ui, &l.shares);
        let shared = o.rep.findings.iter().any(|f| f.id == "gpu-shared");
        let text = match l.main() {
            Some(Limit::Gpu) if shared => "Other programs used the card at the same time. Close them first, before you lower any picture settings.".into(),
            Some(Limit::Gpu) if l.cpu_fps > l.gpu_fps * 1.1 => format!("The processor alone could reach {}, so a lighter picture would make the game faster.", reach(l.cpu_fps)),
            Some(Limit::Cpu | Limit::CpuAll) if l.gpu_fps > l.cpu_fps * 1.1 => format!("The graphics card alone could reach {}. Lower picture settings would hardly help here.", reach(l.gpu_fps)),
            Some(Limit::Cap) => match l.cap.map(|c| c.kind) {
                Some(CapKind::VSync | CapKind::VSyncOther | CapKind::Screen) => "The game waits for your screen. That is fine as long as the FPS are high enough for you.".into(),
                Some(CapKind::VSyncStep(_)) => "The game waits for your screen, but skips refreshes because frames are slightly too slow for it.".into(),
                Some(CapKind::VariableRefresh) => "The limit sits just below what your screen can show. That is on purpose and good.".into(),
                _ if l.gpu_fps > 0.0 => {
                    let free = if l.cpu_fps > 0.0 { l.gpu_fps.min(l.cpu_fps) } else { l.gpu_fps };
                    let busy = l.cpu_fps > 0.0 && l.cpu_fps <= l.gpu_fps;
                    if free > l.cap.map_or(0.0, |c| c.fps) * if busy { 1.03 } else { 1.15 } {
                        format!("Without the limit your PC could reach {}.", l.reach(free))
                    } else {
                        "The limit is close to what your PC can do, so it hardly holds the game back.".into()
                    }
                }
                _ => "Your PC could go faster, the limit holds the game back on purpose.".into(),
            },
            _ => String::new(),
        };
        if !text.is_empty() {
            ui.add_space(2.0);
            ui.label(txt(text, 14.0, t.ink2));
        }
    });
}

pub fn action_words(a: &Action) -> &'static str {
    match a {
        Action::Close(_) => "Choose what to close",
        Action::FreeMemory => "Free up RAM",
        Action::Settings(_) => "Open the setting",
        Action::Set(_) => "Change it now",
        Action::Checkup => "Go to the check-up",
    }
}

fn findings(o: &mut Open, ui: &mut Ui) -> Option<Wish> {
    if o.rep.findings.is_empty() {
        return None;
    }
    let mut wish = None;
    section(ui, "What Frame Doctor found");
    let list = o.rep.findings.clone();
    for (i, f) in list.iter().enumerate() {
        if i > 0 {
            ui.add_space(8.0);
        }
        if let Some(w) = finding(o, ui, f, i == 0) {
            wish = Some(w);
        }
    }
    wish
}

fn finding(o: &mut Open, ui: &mut Ui, f: &Finding, first: bool) -> Option<Wish> {
    let t = t();
    let mut wish = None;
    let (s, color, word) = severity_look(f.severity);
    let open = (first || f.severity >= Severity::Medium) != o.turned.contains(&f.id);
    card_with(ui, 16, t.card, |ui| {
        let head = ui
            .scope(|ui| {
                parts::ends(
                    ui,
                    26.0,
                    |ui| {
                        ui.label(icon(s, 19.0, color));
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(strong(&f.title, 16.0)).selectable(false).truncate());
                    },
                    |ui| {
                        ui.label(icon(if open { sign::DOWN } else { sign::RIGHT }, 11.0, t.ink3));
                        ui.add_space(4.0);
                        badge(ui, word, color);
                    },
                );
            })
            .response;
        let r = ui.interact(head.rect, ui.scope_id().with(("finding", &f.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, &f.title));
        if r.has_focus() {
            chart::outline(ui, head.rect.expand(4.0));
        }
        if r.clicked() && !o.turned.remove(&f.id) {
            o.turned.insert(f.id.clone());
        }
        if !open {
            return;
        }
        ui.horizontal_top(|ui| {
            ui.add_space(31.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.label(txt(&f.text, 14.0, t.ink2));
                if !f.fixes.is_empty() {
                    ui.add_space(6.0);
                    ui.label(strong("What helps", 14.0));
                    for (i, x) in f.fixes.iter().enumerate() {
                        ui.horizontal_top(|ui| {
                            ui.label(txt(format!("{}.", i + 1), 14.0, t.ink3));
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.label(txt(&x.text, 14.0, t.ink));
                                if let Some(a) = x.action.as_ref().filter(|_| o.elsewhere.is_none()) {
                                    if button_sized(ui, Kind::Normal, "", action_words(a), 28.0, 13.0).clicked() {
                                        wish = Some(Wish::Do(a.clone()));
                                    }
                                    ui.add_space(2.0);
                                }
                            });
                        });
                    }
                }
                if !f.evidence.is_empty() {
                    ui.add_space(6.0);
                    ui.label(strong("What was measured", 14.0));
                    for e in &f.evidence {
                        ui.horizontal_top(|ui| {
                            ui.label(txt("•", 13.5, t.ink3));
                            ui.add(egui::Label::new(txt(e, 13.5, t.ink2)).wrap());
                        });
                    }
                }
                if let Some(at) = f.times.first() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if button_sized(ui, Kind::Quiet, "", "Show it in the chart", 26.0, 13.0).clicked() {
                            let i = o.rep.stutters.iter().enumerate().filter(|(_, s)| f.times.iter().any(|t| (t - s.t).abs() < 0.2)).max_by(|a, b| a.1.extra_ms.total_cmp(&b.1.extra_ms));
                            o.picked = i.map(|i| i.0);
                            o.view.show(i.map_or(*at, |i| i.1.t), 4.0);
                            o.to_chart = true;
                        }
                    });
                }
            });
        });
    });
    wish
}

/// The rows of "where the time went".
pub fn trail_rows(a: &Trail, b: &Trail) -> Vec<(&'static str, f32, f32)> {
    let all = [
        ("The game's own work", a.run_ms, b.run_ms),
        ("Graphics card", a.gpu_ms, b.gpu_ms),
        ("Graphics card, other program", a.gpu_other_ms, b.gpu_other_ms),
        ("Waiting for a free core", a.starved_ms, b.starved_ms),
        ("Loading from disk", a.disk_ms + a.paging_ms, b.disk_ms + b.paging_ms),
        ("Waiting for screen or timer", a.pause_ms, b.pause_ms),
        ("Windows, drivers, other programs", a.other_ms, b.other_ms),
        ("Not clear", a.unknown_ms, b.unknown_ms),
    ];
    let mut v: Vec<_> = all.into_iter().filter(|r| r.1 > a.len_ms * 0.02 || r.2 > b.len_ms * 0.05).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

fn moment(o: &mut Open, ui: &mut Ui, i: usize) {
    let t = t();
    let Some(s) = o.rep.stutters.get(i).cloned() else {
        o.picked = None;
        return;
    };
    let Some(sp) = o.rec.spikes.get(s.spike).cloned() else { return };
    let n = o.rep.stutters.len();
    card_with(ui, 16, t.raised, |ui| {
        parts::ends(
            ui,
            28.0,
            |ui| {
                ui.label(strong(format!("Stutter at {}", clock(s.t)), 16.0));
                ui.label(body(format!("{} instead of {}", ms(sp.ms), ms(sp.normal_ms))));
            },
            |ui| {
                if button_sized(ui, Kind::Quiet, sign::CLOSE, "", 26.0, 12.0).on_hover_text("Close").clicked() {
                    o.picked = None;
                }
                if n > 1 {
                    if button_sized(ui, Kind::Normal, "", "Next", 26.0, 13.0).clicked() {
                        o.picked = Some((i + 1) % n);
                    }
                    if button_sized(ui, Kind::Normal, "", "Previous", 26.0, 13.0).clicked() {
                        o.picked = Some((i + n - 1) % n);
                    }
                    ui.label(small(format!("{} of {n}", i + 1)));
                }
            },
        );
        if o.picked != Some(i)
            && let Some(p) = o.picked
        {
            let at = o.rep.stutters[p].t;
            if at < o.view.from || at > o.view.to {
                o.view.show(at, (o.view.to - o.view.from) / 2.0);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(body("Because of:"));
            let list: Vec<String> = s.causes.iter().map(|(c, p)| if s.causes.len() == 1 { cause_label(c) } else { format!("{} {:.0}%", cause_label(c), p * 100.0) }).collect();
            ui.label(txt(list.join(", "), 14.0, t.ink));
            if sp.screen {
                ui.label(body("(the game sent this picture in time, only the screen got it late)"));
            }
        });
        ui.add_space(6.0);
        let w = ui.available_width();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(w * 0.60);
                let usual = usual(&o.rec);
                let rows = trail_rows(&sp.b.trail, &usual);
                chart::pairs(ui, &rows, ("This frame", "A usual frame"));
            });
            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 3.0;
                let b = &sp.b;
                let list = |ui: &mut Ui, head: &str, v: Vec<String>| {
                    if !v.is_empty() {
                        ui.label(strong(head, 13.0));
                        for x in v.into_iter().take(4) {
                            ui.add(egui::Label::new(txt(x, 13.0, t.ink2)).truncate());
                        }
                        ui.add_space(5.0);
                    }
                };
                let name = |x: &str| nice_name(x);
                list(ui, "Code that was running", b.trail.modules.iter().filter(|m| m.ms > sp.ms * 0.04).map(|m| format!("{}, {}", m.name, ms(m.ms))).collect());
                // Added up over all cores, so a share says more than a time.
                let all = b.len_ms.max(sp.ms) * o.rec.system.threads.max(1) as f32;
                list(ui, "Other programs' share of the processor", b.others.iter().filter(|x| x.ms > all * 0.01).map(|x| format!("{}, {:.0}%", name(&x.name), x.ms / all * 100.0)).collect());
                list(
                    ui,
                    "Files the game read",
                    b.files.iter().filter(|f| f.max_ms > 0.5 || f.mb > 0.5).map(|f| format!("{}, {:.1} MB", f.path.rsplit('\\').next().unwrap_or(""), f.mb)).collect(),
                );
                list(ui, "Programs that just started", sp.started.iter().map(|x| name(x)).collect());
                if b.shader_ms > 1.0 {
                    list(ui, "Shaders", vec![format!("{} spent building them, {} from scratch", ms(b.shader_ms), b.shader_misses)]);
                }
            });
        });
    });
}

/// An average ordinary frame of the recording.
fn usual(r: &Recording) -> Trail {
    let mut sum = fd_core::model::Breakdown::default();
    r.normal.iter().for_each(|b| sum.add(b));
    let k = 1.0 / r.normal.len().max(1) as f32;
    let mut t = sum.trail;
    for v in [&mut t.len_ms, &mut t.run_ms, &mut t.gpu_ms, &mut t.gpu_other_ms, &mut t.starved_ms, &mut t.disk_ms, &mut t.paging_ms, &mut t.pause_ms, &mut t.other_ms, &mut t.unknown_ms] {
        *v *= k;
    }
    t
}

fn lines(r: &Recording, rep: &Report) -> Vec<Line> {
    let gpu = r.game.gpu.unwrap_or(0);
    let info = r.system.gpus.get(gpu);
    let of = |f: &dyn Fn(&Second) -> Option<f32>| -> Vec<(f64, f32)> { r.timeline.iter().filter_map(|s| f(s).map(|v| (s.t, v))).collect() };
    let card = |f: &dyn Fn(&fd_core::model::GpuSample) -> f32| of(&|s| s.gpus.get(gpu).map(f).filter(|v| *v > 0.0));
    let name = info.map_or("Graphics card".into(), |g| short_card(&g.name));
    let percent: fn(f32) -> String = |v| format!("{v:.0}%");
    let mut out = Vec::new();
    let mut add = |title: String, points: Vec<(f64, f32)>, range, show: fn(f32) -> String, limit: Option<(f32, String)>| {
        if points.len() > 1 {
            out.push(Line { title, points, range, show, limit });
        }
    };
    add("Frames per second".into(), rep.limits.moments.iter().map(|m| (m.t, m.fps)).collect(), None, |v| format!("{v:.0} FPS"), None);
    add(format!("{name}, busy"), card(&|g| g.load), Some((0.0, 100.0)), percent, None);
    add("Processor, all cores".into(), of(&|s| Some(s.cpu_load)), Some((0.0, 100.0)), percent, None);
    add("Processor, busiest core".into(), of(&|s| Some(s.core_max)), Some((0.0, 100.0)), percent, None);
    add(format!("{name}, clock"), card(&|g| g.core_mhz), None, |v| format!("{v:.0} MHz"), None);
    add("Processor, clock".into(), of(&|s| Some(s.cpu_mhz / 1000.0).filter(|v| *v > 0.0)), None, |v| format!("{v:.2} GHz"), None);
    add(format!("{name}, temperature"), card(&|g| g.temp_c), None, |v| format!("{v:.0} °C"), info.filter(|g| g.slow_temp_c > 0.0).map(|g| (g.slow_temp_c, format!("slows down at {:.0} °C", g.slow_temp_c))));
    add(format!("{name}, power"), card(&|g| g.power_w), None, |v| format!("{v:.0} W"), info.filter(|g| g.power_limit_w > 0.0).map(|g| (g.power_limit_w, format!("limit {:.0} W", g.power_limit_w))));
    let vram = info.map_or(0.0, |g| g.vram_mb / 1024.0);
    add("Graphics memory in use".into(), card(&|g| g.vram_used_mb / 1024.0), (vram > 0.0).then_some((0.0, vram)), |v| format!("{v:.1} GB"), None);
    let ram = r.timeline.first().map_or(0.0, |s| (s.ram_used_mb + s.ram_avail_mb) / 1024.0);
    add("RAM in use".into(), of(&|s| Some(s.ram_used_mb / 1024.0).filter(|v| *v > 0.0)), (ram > 0.0).then_some((0.0, ram)), |v| format!("{v:.0} GB"), None);
    add("Busiest disk".into(), of(&|s| Some(s.disk_busy)), Some((0.0, 100.0)), percent, None);
    add("Connection to the internet".into(), of(&|s| Some(s.ping_net_ms).filter(|v| *v >= 0.0)), None, |v| format!("{v:.0} ms"), None);
    out
}

fn more(o: &mut Open, ui: &mut Ui, wish: &mut Option<Wish>) {
    let t = t();
    section(ui, "More");
    card(ui, |ui| {
        parts::fold(ui, &mut o.show_lines, "All measurements", "clocks, temperatures, memory and more, second by second");
        if o.show_lines {
            ui.add_space(6.0);
            let lines = &o.lines;
            let v = &mut o.view;
            for pair in lines.chunks(2) {
                columns(ui, 2, 28.0, |ui, i| {
                    if let Some(l) = pair.get(i) {
                        chart::line(ui, v, l);
                    }
                });
                ui.add_space(10.0);
            }
        }
        ui.separator();
        let n = o.rep.stutters.len();
        parts::fold(ui, &mut o.show_table, "List of stutters", &format!("{n} in all"));
        if o.show_table {
            table(o, ui);
        }
        ui.separator();
        parts::fold(ui, &mut o.show_numbers, "Figures and PC", "for comparing and for asking others");
        if o.show_numbers {
            ui.add_space(4.0);
            numbers(o, ui);
        }
    });
    ui.add_space(12.0);
    card_with(ui, 16, t.card, |ui| {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::left_to_right(Align::Center), |ui| {
            ui.label(txt("Your note", 14.0, t.ink2));
            let r = ui.add(egui::TextEdit::singleline(&mut o.note).hint_text("For example: high settings, before the new driver").desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            if r.lost_focus() && o.note != o.item.note {
                *wish = Some(Wish::Note(o.note.trim().to_string()));
            }
        });
    });
}

fn table(o: &mut Open, ui: &mut Ui) {
    let t = t();
    egui::ScrollArea::vertical().id_salt("stutter-table").max_height(320.0).min_scrolled_height(320.0).show(ui, |ui| {
        egui::Grid::new("stutters").num_columns(5).spacing([26.0, 5.0]).show(ui, |ui| {
            for h in ["When", "Took", "Usually", "Because of", ""] {
                ui.label(txt(h, 12.5, t.ink3));
            }
            ui.end_row();
            let mut go = None;
            for (i, s) in o.rep.stutters.iter().enumerate() {
                ui.label(txt(format!("{}{}", clock(s.t), if s.marked { "  (marked)" } else { "" }), 13.5, t.ink));
                ui.label(txt(ms(s.worst_ms), 13.5, t.ink));
                ui.label(txt(ms(s.normal_ms), 13.5, t.ink2));
                ui.label(txt(cause_label(s.cause()), 13.5, t.ink));
                if parts::link(ui, "Show").clicked() {
                    go = Some(i);
                }
                ui.end_row();
            }
            if let Some(i) = go {
                o.picked = Some(i);
                o.view.show(o.rep.stutters[i].t, 4.0);
                o.to_chart = true;
            }
        });
    });
}

pub fn number_rows(r: &Recording, rep: &Report) -> (Vec<(&'static str, String)>, Vec<(&'static str, String)>) {
    let s = &rep.stats;
    let y = &r.system;
    let fps = |v: f32| if v > 0.0 { format!("{v:.1} FPS") } else { String::new() };
    let a = vec![
        ("Frames", format!("{} in {:.0} seconds of play", s.frames, s.seconds)),
        ("Average", fps(s.fps)),
        ("1% low", fps(s.low1)),
        ("0.1% low", fps(s.low01)),
        ("Usual frame", ms(s.median_ms)),
        ("99% of frames within", ms(s.p99_ms)),
        ("Longest frame", ms(s.max_ms)),
        ("Card's work per frame", if s.gpu_ms > 0.0 { ms(s.gpu_ms) } else { String::new() }),
        ("Way to the screen", s.mode.label().to_string()),
        ("Frames never shown", if s.dropped > 0 { s.dropped.to_string() } else { String::new() }),
        ("Used by Frame Doctor", format!("{:.1}% of the processor", r.own_cpu)),
    ];
    let screen = fd_core::limits::screen(r).map_or(String::new(), |d| format!("{} × {} at {:.0} Hz", d.width, d.height, d.hz));
    let card = r.game.gpu.and_then(|i| y.gpus.get(i));
    let b = vec![
        ("Processor", y.cpu.clone()),
        ("Graphics card", card.map_or(String::new(), |g| g.name.clone())),
        ("Graphics driver", card.map_or(String::new(), |g| if g.driver_date.is_empty() { g.driver.clone() } else { format!("{} of {}", g.driver, g.driver_date) })),
        ("RAM", if y.ram_gb > 0.0 { format!("{:.0} GB {} at {:.0} MT/s", y.ram_gb, y.ram_type, y.ram_mhz) } else { String::new() }),
        ("Mainboard", y.board.clone()),
        ("Windows", y.windows.clone()),
        ("Screen", screen),
        ("Game file", r.game.exe.clone()),
    ];
    (a, b)
}

fn numbers(o: &Open, ui: &mut Ui) {
    let (a, b) = number_rows(&o.rec, &o.rep);
    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
        let w = ui.available_width() / 2.0 - 10.0;
        for (id, rows) in [("numbers", &a), ("pc", &b)] {
            ui.vertical(|ui| {
                ui.set_width(w);
                parts::facts(ui, id, rows);
            });
        }
    });
}
