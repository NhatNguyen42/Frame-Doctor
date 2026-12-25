//! The pieces the pages are built from.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Painter, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use fd_core::checkup::Status;
use fd_core::report::Severity;

use crate::theme::{font, icons, semi, t};

/// Signs from the symbol font of Windows.
pub mod sign {
    pub const PLAY: &str = "\u{E768}";
    pub const STOP: &str = "\u{E71A}";
    pub const GAME: &str = "\u{E7FC}";
    pub const PULSE: &str = "\u{E9D9}";
    pub const LIST: &str = "\u{E9D5}";
    pub const BOLT: &str = "\u{E945}";
    pub const HISTORY: &str = "\u{E81C}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const BACK: &str = "\u{E72B}";
    pub const CHECK: &str = "\u{E73E}";
    pub const DONE: &str = "\u{E930}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const ERROR: &str = "\u{E783}";
    pub const INFO: &str = "\u{E946}";
    pub const DOWN: &str = "\u{E70D}";
    pub const RIGHT: &str = "\u{E76C}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const SAVE: &str = "\u{E74E}";
    pub const UNDO: &str = "\u{E7A7}";
    pub const FLAG: &str = "\u{E7C1}";
    pub const DELETE: &str = "\u{E74D}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const CLOSE: &str = "\u{E711}";
    pub const SHIELD: &str = "\u{EA18}";
    pub const TIP: &str = "\u{EA80}";
    pub const MEMORY: &str = "\u{E964}";
}

pub fn txt(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s).font(font(size)).color(color)
}
pub fn strong(s: impl Into<String>, size: f32) -> RichText {
    RichText::new(s).font(FontId::new(size, semi())).color(t().ink)
}
pub fn body(s: impl Into<String>) -> RichText {
    txt(s, 14.0, t().ink2)
}
pub fn small(s: impl Into<String>) -> RichText {
    txt(s, 12.5, t().ink3)
}
pub fn icon(s: &str, size: f32, color: Color32) -> RichText {
    RichText::new(s).font(FontId::new(size, icons())).color(color)
}

/// A sign in front of a line of text, in the middle of that line.
pub fn lead(ui: &mut Ui, sign: &str, size: f32, color: Color32) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(size + 4.0, 20.0), Sense::hover());
    ui.painter().text(r.center() + vec2(0.0, 0.5), Align2::CENTER_CENTER, sign, FontId::new(size, icons()), color);
    resp
}

/// A page that scrolls, with its content in a column of comfortable width.
pub fn page(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        let w = ui.available_width();
        let inner = (w - 64.0).clamp(420.0, 1060.0);
        ui.horizontal_top(|ui| {
            ui.add_space(((w - inner) / 2.0).max(24.0));
            ui.vertical(|ui| {
                ui.set_width(inner);
                ui.add_space(28.0);
                add(ui);
                ui.add_space(48.0);
            });
        });
    });
}

pub fn title(ui: &mut Ui, text: &str, under: &str) {
    ui.label(strong(text, 26.0));
    if !under.is_empty() {
        ui.label(body(under));
    }
    ui.add_space(14.0);
}

pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(22.0);
    ui.label(strong(text, 17.0));
    ui.add_space(6.0);
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    card_with(ui, 20, t().card, add)
}

pub fn card_with<R>(ui: &mut Ui, margin: i8, fill: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let f = Frame::new().fill(fill).stroke(Stroke::new(1.0, t().line)).corner_radius(12).inner_margin(Margin::same(margin));
    f.show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    })
    .inner
}

/// A question in the middle of the window. True when it was dismissed by a click beside it or by
/// the escape key.
pub fn dialog(ctx: &egui::Context, id: &str, title: &str, text: &str, add: impl FnOnce(&mut Ui)) -> bool {
    let t = t();
    let shadow = egui::epaint::Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(110) };
    let f = Frame::new().fill(t.card).stroke(Stroke::new(1.0, t.axis)).corner_radius(14).inner_margin(Margin::same(24)).shadow(shadow);
    egui::Modal::new(egui::Id::unique(id))
        .frame(f)
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(strong(title, 19.0));
            ui.label(body(text));
            ui.add_space(14.0);
            add(ui);
        })
        .should_close()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Normal,
    /// Only text until the pointer is on it.
    Quiet,
    Danger,
}

pub fn button(ui: &mut Ui, kind: Kind, sign: &str, text: &str) -> Response {
    button_sized(ui, kind, sign, text, 34.0, 14.0)
}

pub fn button_sized(ui: &mut Ui, kind: Kind, sign: &str, text: &str, height: f32, size: f32) -> Response {
    let t = t();
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::new(size, semi()), Color32::PLACEHOLDER);
    let mark = if sign.is_empty() { 0.0 } else { size + 2.0 + if text.is_empty() { 0.0 } else { 9.0 } };
    let side = if text.is_empty() { 10.0 } else { height * 0.42 };
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + mark + side * 2.0, height), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), text));
    if !ui.is_rect_visible(rect) {
        return r;
    }
    let on = r.hovered() || r.is_pointer_button_down_on();
    let (fill, line, ink) = match kind {
        Kind::Primary => (if on { t.accent_hover } else { t.accent }, Color32::TRANSPARENT, Color32::WHITE),
        Kind::Normal => (if on { t.hover } else { t.raised }, t.line, t.ink),
        Kind::Quiet => (if on { t.raised } else { Color32::TRANSPARENT }, Color32::TRANSPARENT, t.link),
        Kind::Danger => (if on { t.bad } else { Color32::TRANSPARENT }, t.bad, if on { Color32::WHITE } else { t.bad_text }),
    };
    let p = ui.painter();
    let round = CornerRadius::same((height * 0.24) as u8);
    p.rect(rect, round, fill, Stroke::new(1.0, line), StrokeKind::Inside);
    if r.has_focus() {
        p.rect_stroke(rect.expand(2.0), round, Stroke::new(2.0, t.link), StrokeKind::Outside);
    }
    let mut x = rect.left() + side;
    if !sign.is_empty() {
        p.text(pos2(x + (size + 2.0) / 2.0, rect.center().y), Align2::CENTER_CENTER, sign, FontId::new(size + 2.0, icons()), ink);
        x += mark;
    }
    p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, ink);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A few words that do something, inside running text.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let r = ui.add(egui::Label::new(txt(text, 14.0, t().link)).sense(Sense::click()).selectable(false));
    r.widget_info(|| WidgetInfo::labeled(Role::Link, ui.is_enabled(), text));
    if r.hovered() || r.has_focus() {
        let y = r.rect.bottom() - 1.0;
        ui.painter().hline(r.rect.x_range(), y, Stroke::new(1.0, t().link));
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One of the few pages of the app, in the bar on the left.
pub fn nav(ui: &mut Ui, on: bool, sign: &str, text: &str, dot: bool) -> Response {
    let t = t();
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), on, text));
    let p = ui.painter();
    let fill = if on { t.raised } else if r.hovered() { t.raised.gamma_multiply(0.6) } else { Color32::TRANSPARENT };
    p.rect_filled(rect, 8, fill);
    if on {
        p.rect_filled(Rect::from_min_size(rect.left_top() + vec2(0.0, 11.0), vec2(3.0, 18.0)), 2, t.link);
    }
    if r.has_focus() {
        p.rect_stroke(rect, 8, Stroke::new(2.0, t.link), StrokeKind::Inside);
    }
    let ink = if on { t.ink } else { t.ink2 };
    p.text(rect.left_center() + vec2(24.0, 0.0), Align2::CENTER_CENTER, sign, FontId::new(17.0, icons()), ink);
    p.text(rect.left_center() + vec2(46.0, 0.0), Align2::LEFT_CENTER, text, FontId::new(14.0, semi()), ink);
    if dot {
        p.circle_filled(rect.right_center() - vec2(14.0, 0.0), 4.0, t.link);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One choice out of a few, side by side.
pub fn choice<T: PartialEq + Copy>(ui: &mut Ui, now: &mut T, list: &[(T, &str)]) -> bool {
    let t = t();
    let mut changed = false;
    let font = FontId::new(13.0, semi());
    let sizes: Vec<f32> = list.iter().map(|x| ui.painter().layout_no_wrap(x.1.into(), font.clone(), t.ink).size().x + 26.0).collect();
    let (whole, _) = ui.allocate_exact_size(vec2(sizes.iter().sum::<f32>() + 6.0, 34.0), Sense::hover());
    ui.painter().rect(whole, 8, t.raised, Stroke::new(1.0, t.line), StrokeKind::Inside);
    let mut x = whole.left() + 3.0;
    for ((v, text), w) in list.iter().zip(sizes) {
        let rect = Rect::from_min_size(pos2(x, whole.top() + 3.0), vec2(w, 28.0));
        x += w;
        let r = ui.interact(rect, ui.scope_id().with(("choice", text, whole.left() as i32, whole.top() as i32)), Sense::click());
        let on = *now == *v;
        r.widget_info(|| WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), on, *text));
        let p = ui.painter();
        if on {
            p.rect_filled(rect, 6, t.accent);
        } else if r.hovered() {
            p.rect_filled(rect, 6, t.hover);
        }
        if r.has_focus() {
            p.rect_stroke(rect, 6, Stroke::new(2.0, t.link), StrokeKind::Inside);
        }
        p.text(rect.center(), Align2::CENTER_CENTER, *text, font.clone(), if on { Color32::WHITE } else { t.ink2 });
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on {
            *now = *v;
            changed = true;
        }
    }
    changed
}

/// A switch with its label and, below, what it does.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str, under: &str) -> bool {
    let t = t();
    let mut changed = false;
    ui.horizontal_top(|ui| {
        let (rect, r) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
        r.widget_info(|| WidgetInfo::selected(Role::Switch, ui.is_enabled(), *on, text));
        ui.add_space(6.0);
        let l = ui
            .vertical(|ui| {
                ui.set_width(ui.available_width());
                let l = ui.add(egui::Label::new(txt(text, 14.0, t.ink)).sense(Sense::click()).selectable(false));
                if !under.is_empty() {
                    ui.label(small(under));
                }
                l
            })
            .inner;
        if r.clicked() || l.clicked() {
            *on = !*on;
            changed = true;
        }
        let x = ui.ctx().animate_bool_with_time(r.id, *on, 0.12);
        let p = ui.painter();
        let track = if *on { t.accent } else { t.quiet };
        p.rect_filled(rect, 11, track);
        p.circle_filled(pos2(rect.left() + 11.0 + 16.0 * x, rect.center().y), 7.5, Color32::WHITE);
        if r.has_focus() {
            p.rect_stroke(rect.expand(2.0), 13, Stroke::new(2.0, t.link), StrokeKind::Outside);
        }
        r.on_hover_cursor(egui::CursorIcon::PointingHand);
    });
    ui.add_space(6.0);
    changed
}

pub fn severity_look(s: Severity) -> (&'static str, Color32, &'static str) {
    let t = t();
    match s {
        Severity::High => (sign::ERROR, t.bad, "Serious"),
        Severity::Medium => (sign::WARNING, t.serious, "Noticeable"),
        Severity::Low => (sign::WARNING, t.warn, "Small"),
        Severity::Info => (sign::INFO, t.link, "Good to know"),
        Severity::Good => (sign::DONE, t.good, "Good"),
    }
}

pub fn status_look(s: Status) -> (&'static str, Color32, &'static str) {
    let t = t();
    match s {
        Status::Good => (sign::DONE, t.good, "Good"),
        Status::Tip => (sign::INFO, t.link, "Tip"),
        Status::Warn => (sign::WARNING, t.warn, "Look at this"),
        Status::Bad => (sign::ERROR, t.bad, "Problem"),
    }
}

/// A small word on a tinted background.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let t = t();
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::new(11.5, semi()), t.ink);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 26.0, 20.0), Sense::hover());
    ui.painter().rect_filled(rect, 10, color.gamma_multiply(if t.dark { 0.22 } else { 0.16 }));
    ui.painter().circle_filled(rect.left_center() + vec2(10.0, 0.0), 3.5, color);
    ui.painter().galley(pos2(rect.left() + 18.0, rect.center().y - g.size().y / 2.0), g, t.ink);
    r
}

/// One figure with its name, and a word on what it means.
pub fn tile(ui: &mut Ui, label: &str, value: &str, unit: &str, under: &str, tip: &str) {
    let t = t();
    let r = Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(txt(label, 13.0, t.ink2));
            let mut j = LayoutJob::default();
            j.append(value, 0.0, TextFormat { font_id: FontId::new(28.0, semi()), color: t.ink, valign: Align::BOTTOM, ..Default::default() });
            if !unit.is_empty() {
                j.append(&format!(" {unit}"), 0.0, TextFormat { font_id: font(14.0), color: t.ink2, valign: Align::BOTTOM, ..Default::default() });
            }
            ui.label(j);
            ui.label(small(under));
        })
        .response;
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
}

/// Cards of the same width next to each other.
pub fn columns(ui: &mut Ui, n: usize, gap: f32, mut add: impl FnMut(&mut Ui, usize)) {
    let w = (ui.available_width() - gap * (n as f32 - 1.0)) / n as f32;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for i in 0..n {
            ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing.x = 8.0;
                add(ui, i);
            });
        }
    });
}

/// Tiles in one row, or in two where the window is narrow.
pub fn tiles(ui: &mut Ui, n: usize, mut add: impl FnMut(&mut Ui, usize)) {
    let row = if ui.available_width() < 760.0 { n.div_ceil(2) } else { n };
    for from in (0..n).step_by(row) {
        if from > 0 {
            ui.add_space(6.0);
        }
        columns(ui, row, 12.0, |ui, i| {
            if from + i < n {
                add(ui, from + i);
            }
        });
    }
}

/// How full something is.
pub fn meter(ui: &mut Ui, part: f32, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let round = height / 2.0;
    ui.painter().rect_filled(rect, round, color.gamma_multiply(0.22));
    let w = (rect.width() * part.clamp(0.0, 1.0)).max(if part > 0.0 { height } else { 0.0 });
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(w, height)), round, color);
}

/// The sign of the app: a heartbeat, which is what a frame time chart with one stutter looks like.
pub fn logo(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let k = size / 24.0;
    let at = |x: f32, y: f32| c + vec2(x * k, y * k);
    let pts = vec![at(-11.0, 2.0), at(-5.0, 2.0), at(-2.0, -8.0), at(2.0, 9.0), at(5.0, 2.0), at(11.0, 2.0)];
    p.add(Shape::line(pts, Stroke::new(2.4 * k, color)));
}

/// Lines of "name: value" facts.
pub fn facts(ui: &mut Ui, id: &str, rows: &[(&str, String)]) {
    egui::Grid::new(id).num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
        for (k, v) in rows.iter().filter(|r| !r.1.is_empty()) {
            ui.label(txt(*k, 13.5, t().ink3));
            ui.add(egui::Label::new(txt(v, 13.5, t().ink)).wrap());
            ui.end_row();
        }
    });
}

/// A line that opens and closes what is below it.
pub fn fold(ui: &mut Ui, open: &mut bool, text: &str, under: &str) {
    let t = t();
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, ui.is_enabled(), *open, text));
    let p = ui.painter();
    p.text(rect.left_center() + vec2(7.0, 0.0), Align2::CENTER_CENTER, if *open { sign::DOWN } else { sign::RIGHT }, FontId::new(11.0, icons()), t.ink2);
    let w = p.text(rect.left_center() + vec2(24.0, 0.0), Align2::LEFT_CENTER, text, FontId::new(15.0, semi()), t.ink);
    p.text(pos2(w.right() + 12.0, rect.center().y), Align2::LEFT_CENTER, under, font(13.0), t.ink3);
    if r.has_focus() {
        p.rect_stroke(rect, 6, Stroke::new(2.0, t.link), StrokeKind::Inside);
    }
    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        *open = !*open;
    }
}

/// A row with things at its left and right end.
pub fn ends(ui: &mut Ui, height: f32, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), height), Layout::left_to_right(Align::Center), |ui| {
        left(ui);
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

pub fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// How long something took, rounded like the seconds in the texts.
pub fn length(s: f64) -> String {
    clock(s.round())
}

pub fn ms(x: f32) -> String {
    if x < 0.05 {
        return "0 ms".into();
    }
    if x < 10.0 { format!("{x:.1} ms") } else if x < 1000.0 { format!("{x:.0} ms") } else { format!("{:.1} s", x / 1000.0) }
}

/// Centre of what is left of the page.
pub fn middle(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui)) {
    let size: Vec2 = vec2(ui.available_width(), height);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Center), add);
}
