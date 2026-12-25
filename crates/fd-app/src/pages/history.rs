//! All recordings, and two of them side by side.

use std::collections::BTreeSet;

use egui::{Align2, FontId, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use fd_core::model::Recording;
use fd_core::report::Report;
use fd_win::util::local_time;

use crate::app::{App, Page};
use crate::chart::{self, View};
use crate::parts::{self, Kind, body, button, button_sized, card, length, icon, ms, page, section, severity_look, sign, small, strong, txt};
use crate::store::Item;
use crate::theme::{font, icons, limit_look, semi, t};

#[derive(Default)]
pub struct History {
    picked: BTreeSet<String>,
    pair: Option<Box<Pair>>,
    /// About to be deleted, after asking.
    drop: Vec<String>,
    /// The window for choosing a file is open.
    pub choosing: bool,
}

struct Pair {
    before: (Item, Recording, Report),
    after: (Item, Recording, Report),
    views: [View; 2],
}

impl History {
    #[cfg(debug_assertions)]
    pub fn pick(&mut self, files: &[String]) {
        self.picked = files.iter().cloned().collect();
    }
}

/// One recording as a line that can be clicked.
pub fn row(ui: &mut Ui, i: &Item, pick: Option<&mut bool>) -> Response {
    let t = t();
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}, {}", i.name, i.headline)));
    let p = ui.painter();
    p.rect(rect, 10, if r.hovered() { t.raised } else { t.card }, Stroke::new(1.0, if r.has_focus() { t.link } else { t.line }), StrokeKind::Inside);
    let mut x = rect.left() + 16.0;
    if let Some(on) = pick {
        let b = egui::Rect::from_center_size(pos2(x + 9.0, rect.center().y), vec2(18.0, 18.0));
        let c = ui.interact(b.expand(8.0), ui.scope_id().with(("pick", &i.file)), Sense::click()).on_hover_text("Choose two to compare them");
        c.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, &i.name));
        if c.clicked() {
            *on = !*on;
        }
        let p = ui.painter();
        p.rect(b, 4, if *on { t.accent } else { t.raised }, Stroke::new(1.0, if *on { t.accent } else { t.axis }), StrokeKind::Inside);
        if *on {
            p.text(b.center(), Align2::CENTER_CENTER, sign::CHECK, FontId::new(11.0, icons()), egui::Color32::WHITE);
        }
        x += 34.0;
    }
    let (s, color, _) = severity_look(i.severity);
    let p = ui.painter();
    p.text(pos2(x + 10.0, rect.center().y), Align2::CENTER_CENTER, s, FontId::new(19.0, icons()), color);
    x += 34.0;
    let (day, time) = local_time(i.started);
    let right = rect.right() - 16.0;
    let figures = [(format!("{:.0}", i.fps), "FPS"), (format!("{:.0}", i.low1), "slowest"), (i.stutters.to_string(), if i.stutters == 1 { "stutter" } else { "stutters" })];
    let mut fx = right - 3.0 * 78.0;
    let text_room = fx - x - 12.0;
    for (v, n) in figures {
        p.text(pos2(fx + 72.0, rect.top() + 22.0), Align2::RIGHT_CENTER, v, FontId::new(17.0, semi()), t.ink);
        p.text(pos2(fx + 72.0, rect.top() + 42.0), Align2::RIGHT_CENTER, n, font(12.0), t.ink3);
        fx += 78.0;
    }
    let line = |text: String, f: FontId, c| {
        let mut j = egui::text::LayoutJob::simple_singleline(text, f, c);
        j.wrap = egui::text::TextWrapping::truncate_at_width(text_room);
        ui.painter().layout_job(j)
    };
    let a = line(format!("{}  ·  {day}, {time}  ·  {}{}", i.name, length(i.seconds as f64), if i.note.is_empty() { String::new() } else { format!("  ·  {}", i.note) }), font(13.0), t.ink2);
    let b = line(i.headline.clone(), FontId::new(15.0, semi()), t.ink);
    p.galley(pos2(x, rect.top() + 11.0), b, t.ink);
    p.galley(pos2(x, rect.top() + 33.0), a, t.ink2);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let items = app.lib.items.clone();
    app.history.picked.retain(|f| items.iter().any(|i| i.file == *f));
    let mut open = None;
    page(ui, "history", |ui| {
        if let Some(mut p) = app.history.pair.take() {
            if compare(ui, &mut p) {
                app.history.pair = Some(p);
            }
            return;
        }
        parts::title(ui, "Recordings", "Everything stays on this PC. Tick two of them to see what a change has brought.");
        if items.is_empty() {
            card(ui, |ui| {
                parts::middle(ui, 220.0, |ui| {
                    ui.add_space(56.0);
                    ui.label(icon(sign::HISTORY, 34.0, t().ink3));
                    ui.add_space(8.0);
                    ui.label(strong("No recordings yet", 18.0));
                    ui.label(body("After the first one you find it here, with its full report."));
                    ui.add_space(10.0);
                    if button(ui, Kind::Primary, "", "Make the first one").clicked() {
                        app.page = Page::Home;
                    }
                    open_button(app, ui);
                });
            });
            return;
        }
        let n = app.history.picked.len();
        let (mut both, mut away) = (false, false);
        parts::ends(
            ui,
            36.0,
            |ui| {
                ui.add_enabled_ui(n == 2, |ui| both = button(ui, Kind::Primary, "", "Compare the two").clicked());
                if n > 0 {
                    ui.label(small(format!("{n} chosen")));
                }
            },
            |ui| {
                open_button(app, ui);
                away = n > 0 && button(ui, Kind::Quiet, sign::DELETE, if n == 1 { "Delete it" } else { "Delete them" }).clicked();
            },
        );
        if both {
            start_compare(app);
        }
        if away {
            app.history.drop = app.history.picked.iter().cloned().collect();
        }
        ui.add_space(6.0);
        for i in &items {
            let mut on = app.history.picked.contains(&i.file);
            let was = on;
            let r = row(ui, i, Some(&mut on));
            if on != was {
                if on {
                    app.history.picked.insert(i.file.clone());
                } else {
                    app.history.picked.remove(&i.file);
                }
            } else if r.clicked() {
                open = Some(i.clone());
            }
            ui.add_space(2.0);
        }
    });
    if let Some(i) = open {
        app.show_item(&i);
    }
    ask_delete(app, ui);
}

fn open_button(app: &mut App, ui: &mut Ui) {
    ui.add_enabled_ui(!app.history.choosing, |ui| {
        if button(ui, Kind::Normal, sign::FOLDER, "Open a file").on_hover_text("Opens a recording that somebody else saved with \"Everything, for Frame Doctor\"").clicked() {
            app.history.choosing = true;
            app.jobs.choose_recording();
        }
    });
}

fn ask_delete(app: &mut App, ui: &mut Ui) {
    let n = app.history.drop.len();
    if n == 0 {
        return;
    }
    let title = if n == 1 { "Delete this recording?".to_string() } else { format!("Delete {n} recordings?") };
    let dismissed = parts::dialog(ui.ctx(), "delete", &title, "This cannot be undone.", |ui| {
        ui.horizontal(|ui| {
            if button(ui, Kind::Danger, "", "Delete").clicked() {
                for f in std::mem::take(&mut app.history.drop) {
                    app.lib.delete(&f);
                    if app.open.as_ref().is_some_and(|o| o.item.file == f) {
                        app.open = None;
                    }
                }
            }
            if button(ui, Kind::Normal, "", "Keep").clicked() {
                app.history.drop.clear();
            }
        });
    });
    if dismissed {
        app.history.drop.clear();
    }
}

pub fn compare_files(app: &mut App, files: Vec<String>) {
    app.history.picked = files.into_iter().collect();
    app.page = Page::History;
    start_compare(app);
}

pub fn start_compare(app: &mut App) {
    let mut v: Vec<(Item, Recording, Report)> = Vec::new();
    let list: Vec<Item> = app.lib.items.iter().filter(|i| app.history.picked.contains(&i.file)).cloned().collect();
    for i in list {
        match app.lib.load(&i) {
            Ok(r) => {
                let rep = fd_core::report::diagnose(&r);
                v.push((i, r, rep));
            }
            Err(e) => return app.note(format!("This recording cannot be read: {e}"), false),
        }
    }
    v.sort_by_key(|x| x.0.started);
    if let (Some(after), Some(before)) = (v.pop(), v.pop()) {
        let views = [View::new(before.1.seconds), View::new(after.1.seconds)];
        app.history.pair = Some(Box::new(Pair { before, after, views }));
    }
}

/// Two recordings side by side. Returns false when the player is done with it.
fn compare(ui: &mut Ui, p: &mut Pair) -> bool {
    let t = t();
    let mut stay = true;
    ui.horizontal(|ui| {
        if button_sized(ui, Kind::Quiet, sign::BACK, "", 34.0, 15.0).on_hover_text("Back").clicked() {
            stay = false;
        }
        ui.label(strong("Before and after", 24.0));
    });
    ui.add_space(6.0);
    let (a, b) = (&p.before, &p.after);
    let s = (&a.2.stats, &b.2.stats);
    let better = s.1.fps / s.0.fps.max(0.1) - 1.0;
    let smoother = b.2.stutters.len() as f32 / (s.1.seconds / 60.0).max(0.1) - a.2.stutters.len() as f32 / (s.0.seconds / 60.0).max(0.1);
    let head = match (better, smoother) {
        (f, _) if f > 0.03 => format!("{:.0}% more FPS than before", f * 100.0),
        (f, _) if f < -0.03 => format!("{:.0}% fewer FPS than before", -f * 100.0),
        (_, s) if s < -0.9 => "About the same FPS, but fewer stutters".into(),
        (_, s) if s > 0.9 => "About the same FPS, but more stutters".into(),
        _ => "Hardly any difference".into(),
    };
    card(ui, |ui| {
        ui.label(strong(head, 21.0));
        if a.0.exe != b.0.exe {
            ui.label(body("These are two different games, so the figures say little."));
        }
        ui.add_space(8.0);
        egui::Grid::new("compare").num_columns(4).spacing([38.0, 8.0]).show(ui, |ui| {
            ui.label("");
            for (i, name) in [(&a.0, "Before"), (&b.0, "After")] {
                ui.vertical(|ui| {
                    ui.set_min_width(130.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(strong(name, 14.0));
                    let (day, time) = local_time(i.started);
                    ui.label(small(format!("{day}, {time}")));
                    if !i.note.is_empty() {
                        ui.label(small(&i.note));
                    }
                });
            }
            ui.label(small("Change"));
            ui.end_row();
            // More is better for the first group, less for the second.
            let per_minute = |x: &(Item, Recording, Report)| x.2.stutters.len() as f32 / (x.2.stats.seconds / 60.0).max(0.1);
            let rows: [(&str, f32, f32, fn(f32) -> String, bool); 6] = [
                ("Average", s.0.fps, s.1.fps, |v| format!("{v:.0} FPS"), true),
                ("Slowest 1%", s.0.low1, s.1.low1, |v| format!("{v:.0} FPS"), true),
                ("Stutters a minute", per_minute(a), per_minute(b), |v| format!("{v:.1}"), false),
                ("Longest frame", s.0.max_ms, s.1.max_ms, ms, false),
                ("Card's work per frame", s.0.gpu_ms, s.1.gpu_ms, ms, false),
                ("Delay to the screen", s.0.latency_ms, s.1.latency_ms, ms, false),
            ];
            for (name, x, y, show, more) in rows {
                if x <= 0.0 && y <= 0.0 {
                    continue;
                }
                ui.label(txt(name, 14.0, t.ink2));
                ui.label(txt(show(x), 14.0, t.ink));
                ui.label(txt(show(y), 14.0, t.ink));
                let change = if x > 0.0 { (y / x - 1.0) * 100.0 } else { 0.0 };
                let (text, color) = if x <= 0.0 && y > 0.0 {
                    ("new".to_string(), t.bad_text)
                } else if change.abs() < 2.0 || (y - x).abs() < 0.3 {
                    ("the same".into(), t.ink3)
                } else {
                    let good = (change > 0.0) == more;
                    (format!("{change:+.0}%, {}", if good { "better" } else { "worse" }), if good { t.good_text } else { t.bad_text })
                };
                ui.label(txt(text, 14.0, color));
                ui.end_row();
            }
            ui.label(txt("Mostly held back by", 14.0, t.ink2));
            for r in [&a.2, &b.2] {
                ui.label(txt(limit_look(r.limits.main()).1, 14.0, t.ink));
            }
            ui.end_row();
        });
    });
    section(ui, "Frame times on the same scale");
    let usual = s.0.median_ms.max(s.1.median_ms).max(1.0);
    let worst = s.0.max_ms.max(s.1.max_ms);
    let top = worst.min((usual * 6.0).max(50.0)).max(usual * 2.0);
    let [va, vb] = &mut p.views;
    for (x, v, name) in [(&p.before, va, "Before"), (&p.after, vb, "After")] {
        card(ui, |ui| {
            v.begin(ui.ctx());
            ui.label(txt(format!("{name}: {:.0} FPS on average", x.2.stats.fps), 13.5, t.ink2));
            chart::plain(ui, v, &x.1.frames, top, 150.0);
        });
        ui.add_space(8.0);
    }
    stay
}
