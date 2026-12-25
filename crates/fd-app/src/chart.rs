//! The charts. All that show the same recording share one [`View`]: the same stretch of time, and
//! the same moment under the pointer.

use egui::{Align2, Color32, FontId, Mesh, Rect, Response, Sense, Shape, Stroke, StrokeKind, Tooltip, Ui, pos2, vec2};
use fd_core::limits::{Limit, Moment};
use fd_core::model::{Frame, Recording};
use fd_core::report::{Report, cause_label};

use crate::parts::{clock, ms, sign, small, strong, txt};
use crate::theme::{font, icons, limit_look, semi, t};

/// Room for the figures left of a chart.
const LEFT: f32 = 58.0;

#[derive(Clone, Debug)]
pub struct View {
    pub from: f64,
    pub to: f64,
    pub end: f64,
    /// Moment under the pointer, from whichever chart it is on.
    pub hover: Option<f64>,
    next: Option<f64>,
    drag: Option<f64>,
}

impl View {
    pub fn new(end: f64) -> View {
        View { from: 0.0, to: end.max(0.1), end: end.max(0.1), hover: None, next: None, drag: None }
    }

    /// Once per picture, before the charts are drawn.
    pub fn begin(&mut self, ctx: &egui::Context) {
        let new = self.next.take();
        if new != self.hover {
            self.hover = new;
            ctx.request_repaint();
        }
    }

    pub fn is_whole(&self) -> bool {
        self.from <= 0.0 && self.to >= self.end
    }

    pub fn show_all(&mut self) {
        (self.from, self.to) = (0.0, self.end);
    }

    /// Goes to a moment, with some seconds around it.
    pub fn show(&mut self, t: f64, around: f64) {
        let around = around.min(self.end / 2.0);
        self.from = (t - around).clamp(0.0, (self.end - around * 2.0).max(0.0));
        self.to = (self.from + around * 2.0).min(self.end);
    }

    fn x(&self, r: Rect, at: f64) -> f32 {
        r.left() + ((at - self.from) / (self.to - self.from)) as f32 * r.width()
    }
    fn t(&self, r: Rect, x: f32) -> f64 {
        self.from + ((x - r.left()) / r.width()) as f64 * (self.to - self.from)
    }

    /// Pointer on a chart: shows the moment, drag zooms in, double click zooms out.
    fn pointer(&mut self, ui: &Ui, plot: Rect, r: &Response) {
        if let Some(p) = r.hover_pos() {
            self.next = Some(self.t(plot, p.x.clamp(plot.left(), plot.right())));
        }
        if r.double_clicked() {
            self.show_all();
            self.drag = None;
            return;
        }
        let here = r.interact_pointer_pos().map(|p| self.t(plot, p.x.clamp(plot.left(), plot.right())));
        if r.drag_started() {
            self.drag = ui.input(|i| i.pointer.press_origin()).map(|p| self.t(plot, p.x.clamp(plot.left(), plot.right())));
        }
        if let (true, Some(a), Some(b)) = (r.dragged() || r.drag_stopped(), self.drag, here) {
            let (a, b) = (a.min(b), a.max(b));
            let rect = Rect::from_x_y_ranges(self.x(plot, a)..=self.x(plot, b), plot.y_range());
            ui.painter().rect_filled(rect, 0, t().link.gamma_multiply(0.18));
            if r.drag_stopped() {
                self.drag = None;
                if b - a > 0.05 && rect.width() > 6.0 {
                    (self.from, self.to) = (a, b);
                }
            }
        }
    }
}

/// Steps that people count in, so that about `n` fit into the range.
fn step(range: f64, n: f64) -> f64 {
    let raw = (range / n).max(1e-9);
    let p = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|k| k * p).find(|s| *s >= raw * 0.999).unwrap_or(raw)
}

fn time_step(range: f64, n: f64) -> f64 {
    let raw = range / n;
    if raw < 1.0 {
        return step(range, n);
    }
    [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0].into_iter().find(|s| *s >= raw).unwrap_or(600.0)
}

fn time_axis(ui: &Ui, v: &View, plot: Rect, y: f32) {
    let t = t();
    let s = time_step(v.to - v.from, (plot.width() / 90.0) as f64);
    let mut at = (v.from / s).ceil() * s;
    while at <= v.to + 1e-9 {
        let x = v.x(plot, at);
        ui.painter().vline(x, plot.y_range(), Stroke::new(1.0, t.grid));
        let text = if s < 1.0 { format!("{}:{:0w$.p$}", at as u64 / 60, at % 60.0, w = if s < 0.1 { 5 } else { 4 }, p = if s < 0.1 { 2 } else { 1 }) } else { clock(at + 0.001) };
        // The outermost ones must not stick out.
        let align = if x > plot.right() - 14.0 { Align2::RIGHT_TOP } else if x < plot.left() + 6.0 { Align2::LEFT_TOP } else { Align2::CENTER_TOP };
        ui.painter().text(pos2(x, y), align, text, font(11.5), t.ink3);
        at += s;
    }
}

/// Horizontal lines with figures. Returns where a value belongs.
fn value_axis(ui: &Ui, plot: Rect, lo: f32, hi: f32, n: f64, label: impl Fn(f32) -> String) {
    let t = t();
    let s = step((hi - lo) as f64, n) as f32;
    let mut v = (lo / s).ceil() * s;
    while v <= hi * 1.0001 {
        let y = plot.bottom() - (v - lo) / (hi - lo) * plot.height();
        let base = (v - lo).abs() < s * 0.01;
        ui.painter().hline(plot.x_range(), y, Stroke::new(1.0, if base { t.axis } else { t.grid }));
        ui.painter().text(pos2(plot.left() - 8.0, y), Align2::RIGHT_CENTER, label(v), font(11.5), t.ink3);
        v += s;
    }
}

/// Fills the space under a line.
fn wash(ui: &Ui, pts: &[(f32, f32, f32)], color: Color32) {
    let mut m = Mesh::default();
    for (i, (x, top, bottom)) in pts.iter().enumerate() {
        m.colored_vertex(pos2(*x, *top), color);
        m.colored_vertex(pos2(*x, *bottom), color);
        if i > 0 {
            let k = i as u32 * 2;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    ui.painter().add(Shape::mesh(m));
}

/// Longest and shortest frame in each column of pixels: (x, longest, shortest).
fn squeeze(v: &View, plot: Rect, frames: &[Frame], value: impl Fn(&Frame) -> f32) -> Vec<(f32, f32, f32)> {
    let mut out: Vec<(f32, f32, f32)> = Vec::new();
    for f in frames {
        let (x, y) = (v.x(plot, f.t), value(f));
        match out.last_mut() {
            Some(l) if x - l.0 < 1.0 => (l.1, l.2) = (l.1.max(y), l.2.min(y)),
            _ => out.push((x, y, y)),
        }
    }
    out
}

fn visible<'a>(v: &View, frames: &'a [Frame]) -> &'a [Frame] {
    let a = frames.partition_point(|f| f.t < v.from).saturating_sub(1);
    let b = (frames.partition_point(|f| f.t <= v.to) + 1).min(frames.len());
    &frames[a..b.max(a)]
}

/// The moment a chart is about: what sets the pace during this second.
pub fn moment_at(list: &[Moment], at: f64) -> Option<&Moment> {
    list.get(list.partition_point(|m| m.t < at)).or(list.last())
}

/// Every frame of the recording, with the stutters above and what set the pace below.
pub fn frames(ui: &mut Ui, v: &mut View, r: &Recording, rep: &Report, picked: &mut Option<usize>, height: f32) {
    let t = t();
    let (whole, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    let plot = Rect::from_min_max(whole.min + vec2(LEFT, 24.0), whole.max - vec2(2.0, 38.0));
    let list = visible(v, &r.frames);
    let worst = list.iter().map(|f| f.ms).fold(0.0, f32::max);
    let usual = rep.stats.median_ms.max(1.0);
    // Very long frames would press all others flat, so they are cut off and get their length written on.
    let top = worst.min((usual * 7.0).max(50.0)).max(usual * 2.0) * 1.06;
    let hi = (top as f64 / step(top as f64, 4.0)).ceil() as f32 * step(top as f64, 4.0) as f32;
    let y = |ms: f32| plot.bottom() - (ms / hi).min(1.0) * plot.height();
    time_axis(ui, v, plot, plot.bottom() + 20.0);
    value_axis(ui, plot, 0.0, hi, 4.0, |x| if x == 0.0 { "0".into() } else { format!("{x:.0} ms") });

    let p = ui.painter_at(Rect::from_min_max(pos2(plot.left() - 6.0, whole.top()), whole.max));
    // Parts that do not count, because the player was somewhere else.
    for (a, b) in rep.away.iter().filter(|(a, b)| *b > v.from && *a < v.to) {
        let r = Rect::from_x_y_ranges(v.x(plot, *a).max(plot.left())..=v.x(plot, *b).min(plot.right()), plot.y_range());
        p.rect_filled(r, 0, t.ink3.gamma_multiply(0.13));
        if r.width() > 74.0 {
            p.text(pos2(r.center().x, whole.top() + 10.0), Align2::CENTER_CENTER, "not in front", FontId::proportional(11.5), t.ink3);
        }
    }
    let cols = squeeze(v, plot, list, |f| f.ms);
    let line: Vec<_> = cols.iter().map(|c| pos2(c.0, y(c.1))).collect();
    let clip = ui.clip_rect();
    ui.set_clip_rect(clip.intersect(plot.expand2(vec2(0.0, 1.0))));
    wash(ui, &cols.iter().map(|c| (c.0, y(c.1), plot.bottom())).collect::<Vec<_>>(), t.series[0].gamma_multiply(0.12));
    wash(ui, &cols.iter().map(|c| (c.0, y(c.1), y(c.2))).collect::<Vec<_>>(), t.series[0].gamma_multiply(0.30));
    ui.painter().add(Shape::line(line, Stroke::new(1.6, t.series[0])));
    ui.set_clip_rect(clip);

    // What set the pace, second by second.
    let strip = Rect::from_min_max(pos2(plot.left(), plot.bottom() + 6.0), pos2(plot.right(), plot.bottom() + 14.0));
    let ms_ = &rep.limits.moments;
    let mut i = ms_.partition_point(|m| m.t < v.from);
    while i < ms_.len() {
        let from = if i == 0 { 0.0 } else { ms_[i - 1].t };
        if from > v.to {
            break;
        }
        let look = limit_look(ms_[i].limit);
        let mut j = i;
        while j + 1 < ms_.len() && limit_look(ms_[j + 1].limit).0 == look.0 {
            j += 1;
        }
        let a = v.x(plot, from).max(strip.left());
        // The last one also stands for the rest of a second behind it.
        let end = if j + 1 == ms_.len() { v.end.max(ms_[j].t) } else { ms_[j].t };
        let b = v.x(plot, end).min(strip.right());
        // A small gap keeps neighbours apart for eyes that do not see the colours.
        let gap = if b < strip.right() - 0.5 && b - a > 4.0 { 2.0 } else { 0.0 };
        p.rect_filled(Rect::from_x_y_ranges(a..=b - gap, strip.y_range()), 1, look.2);
        i = j + 1;
    }

    // Stutters.
    let lane = whole.top() + 10.0;
    let mark = |c: egui::Pos2, size: f32, color| {
        p.add(Shape::convex_polygon(vec![c + vec2(-size, -size), c + vec2(size, -size), c + vec2(0.0, size * 0.9)], color, Stroke::new(1.5, t.card)));
    };
    let mut near: Option<(usize, f32)> = None;
    for (i, s) in rep.stutters.iter().enumerate().filter(|(_, s)| s.t >= v.from && s.t <= v.to) {
        let x = v.x(plot, s.t);
        let on = *picked == Some(i);
        if on {
            p.vline(x, plot.y_range(), Stroke::new(1.0, t.ink2));
        }
        mark(pos2(x, lane), if on { 7.0 } else { 5.0 }, if on { t.ink } else { t.serious });
        if let Some(h) = resp.hover_pos() {
            let d = (h.x - x).abs();
            if d < 9.0 && near.is_none_or(|n| d < n.1) {
                near = Some((i, d));
            }
        }
    }
    for m in r.marks.iter().filter(|m| **m >= v.from && **m <= v.to) {
        p.text(pos2(v.x(plot, *m), lane), Align2::CENTER_CENTER, sign::FLAG, FontId::new(12.0, icons()), t.link);
    }
    // Lengths of the worst ones, as far as there is room.
    let mut tall: Vec<_> = rep.stutters.iter().filter(|s| s.t >= v.from && s.t <= v.to).collect();
    tall.sort_by(|a, b| b.worst_ms.total_cmp(&a.worst_ms));
    let mut taken: Vec<f32> = Vec::new();
    for s in tall.into_iter().take(12) {
        let x = v.x(plot, s.t);
        let room = rep.stutters.iter().map(|s| v.x(plot, s.t)).chain([plot.right()]).all(|o| o < x + 1.0 || o > x + 54.0);
        if taken.len() < 6 && taken.iter().all(|o| (o - x).abs() > 74.0) && room {
            p.text(pos2(x + 9.0, lane - 1.0), Align2::LEFT_CENTER, ms(s.worst_ms), FontId::new(11.5, semi()), t.ink);
            taken.push(x);
        }
    }

    v.pointer(ui, plot, &resp);
    if let Some(at) = v.hover.filter(|h| *h >= v.from && *h <= v.to) {
        let i = r.frames.partition_point(|f| f.t < at).min(r.frames.len().saturating_sub(1));
        // The longest frame within a few pixels is the one people point at.
        let reach = (v.to - v.from) / plot.width() as f64 * 2.0;
        let f = visible(&View { from: at - reach, to: at + reach, ..v.clone() }, &r.frames).iter().filter(|f| (f.t - at).abs() <= reach).max_by(|a, b| a.ms.total_cmp(&b.ms)).or(r.frames.get(i));
        p.vline(v.x(plot, at), plot.y_range(), Stroke::new(1.0, t.ink3));
        if let Some(f) = f {
            let c = pos2(v.x(plot, f.t), y(f.ms));
            p.circle(c, 4.0, t.series[0], Stroke::new(2.0, t.card));
            if resp.hovered() && !resp.dragged() {
                Tooltip::for_widget(&resp).at_pointer().show(|ui| {
                    ui.set_max_width(260.0);
                    if let Some((i, _)) = near {
                        let s = &rep.stutters[i];
                        ui.label(strong(format!("Stutter, {}", ms(s.worst_ms)), 15.0));
                        ui.label(small(format!("At {}. Click for details", clock(s.t))));
                        ui.label(txt(cause_label(s.cause()), 13.5, t.ink2));
                    } else {
                        ui.label(strong(ms(f.ms), 15.0));
                        ui.label(small(format!("At {}, the same as {:.0} FPS", clock(f.t), 1000.0 / f.ms.max(0.01))));
                        if rep.away.iter().any(|(a, b)| at > *a && at <= *b) {
                            ui.label(txt("Does not count, the game was not in front", 13.5, t.ink2));
                        } else if let Some(m) = moment_at(&rep.limits.moments, at) {
                            swatch_row(ui, limit_look(m.limit));
                        }
                    }
                });
            }
        }
    }
    if resp.clicked() {
        *picked = near.map(|n| n.0).filter(|n| *picked != Some(*n));
    }
}

/// Only the frame times, on a given scale, so that two recordings can be compared by eye.
pub fn plain(ui: &mut Ui, v: &mut View, list: &[Frame], top: f32, height: f32) {
    let t = t();
    let (whole, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    let plot = Rect::from_min_max(whole.min + vec2(LEFT, 8.0), whole.max - vec2(2.0, 20.0));
    let s = step(top as f64, 3.0) as f32;
    let hi = (top / s).ceil() * s;
    let y = |ms: f32| plot.bottom() - (ms / hi).min(1.0) * plot.height();
    time_axis(ui, v, plot, plot.bottom() + 4.0);
    value_axis(ui, plot, 0.0, hi, 3.0, |x| if x == 0.0 { "0".into() } else { format!("{x:.0} ms") });
    let cols = squeeze(v, plot, visible(v, list), |f| f.ms);
    let clip = ui.clip_rect();
    ui.set_clip_rect(clip.intersect(plot.expand2(vec2(0.0, 1.0))));
    wash(ui, &cols.iter().map(|c| (c.0, y(c.1), y(c.2))).collect::<Vec<_>>(), t.series[0].gamma_multiply(0.30));
    ui.painter().add(Shape::line(cols.iter().map(|c| pos2(c.0, y(c.1))).collect(), Stroke::new(1.6, t.series[0])));
    ui.set_clip_rect(clip);
    v.pointer(ui, plot, &resp);
    if let Some(at) = v.hover.filter(|_| resp.hovered())
        && let Some(f) = list.get(list.partition_point(|f| f.t < at).min(list.len().saturating_sub(1)))
    {
        ui.painter().vline(v.x(plot, f.t), plot.y_range(), Stroke::new(1.0, t.ink3));
        Tooltip::for_widget(&resp).at_pointer().show(|ui| {
            ui.label(strong(ms(f.ms), 15.0));
            ui.label(small(format!("At {}, the same as {:.0} FPS", clock(f.t), 1000.0 / f.ms.max(0.01))));
        });
    }
}

/// White where it can be read on this colour, otherwise nearly black.
pub fn ink_on(c: Color32) -> Color32 {
    let l = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04 { v / 12.9 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let y = 0.2126 * l(c.r()) + 0.7152 * l(c.g()) + 0.0722 * l(c.b());
    if 1.05 / (y + 0.05) >= 3.0 { Color32::WHITE } else { Color32::from_rgb(11, 11, 11) }
}

fn swatch_row(ui: &mut Ui, look: (usize, &str, Color32)) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        ui.painter().rect_filled(r, 2, look.2);
        ui.label(txt(look.1, 13.5, t().ink2));
    });
}

/// The whole time split by what set the pace, as one bar with a legend.
pub fn pace_bar(ui: &mut Ui, shares: &[(Limit, f32)]) {
    let t = t();
    let mut parts: Vec<(usize, &str, Color32, f32)> = Vec::new();
    for (l, s) in shares.iter().filter(|s| s.1 >= 0.005) {
        let k = limit_look(Some(*l));
        match parts.iter_mut().find(|p| p.0 == k.0) {
            Some(p) => p.3 += s,
            None => parts.push((k.0, k.1, k.2, *s)),
        }
    }
    parts.sort_by_key(|p| p.0);
    let sum: f32 = parts.iter().map(|p| p.3).sum();
    if sum <= 0.0 {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    let room = rect.width() - 2.0 * (parts.len() as f32 - 1.0);
    let mut x = rect.left();
    for (n, name, color, s) in &parts {
        let w = room * s / sum;
        let b = Rect::from_min_size(pos2(x, rect.top()), vec2(w, 28.0));
        x += w + 2.0;
        let r = ui.interact(b.expand2(vec2(1.0, 0.0)), ui.scope_id().with(("pace", n)), Sense::hover());
        ui.painter().rect_filled(b, 4, if r.hovered() { color.gamma_multiply(0.85) } else { *color });
        let text = format!("{:.0}%", s / sum * 100.0);
        let ink = ink_on(*color);
        let g = ui.painter().layout_no_wrap(text.clone(), FontId::new(13.0, semi()), ink);
        if g.size().x + 16.0 < w {
            ui.painter().galley(pos2(b.left() + 9.0, b.center().y - g.size().y / 2.0), g, ink);
        }
        r.on_hover_ui_at_pointer(|ui| {
            ui.label(strong(text, 15.0));
            ui.label(small(format!("of the time: {name}")));
        });
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (_, name, color, s) in &parts {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(r, 2, *color);
            // A share too small to be printed on the bar goes here.
            let w = room * s / sum;
            let text = if w < 46.0 { format!("{name} {:.0}%", (s / sum * 100.0).max(1.0)) } else { name.to_string() };
            ui.label(txt(text, 13.0, t.ink2));
            ui.add_space(10.0);
        }
    });
}

/// One measurement over time, in a small card of its own.
pub struct Line {
    pub title: String,
    pub points: Vec<(f64, f32)>,
    /// Fixed ends of the scale, as for percentages.
    pub range: Option<(f32, f32)>,
    pub show: fn(f32) -> String,
    /// A limit worth knowing: (value, name).
    pub limit: Option<(f32, String)>,
}

pub fn line(ui: &mut Ui, v: &mut View, l: &Line) {
    let t = t();
    let a = l.points.partition_point(|p| p.0 < v.from).saturating_sub(1);
    let b = (l.points.partition_point(|p| p.0 <= v.to) + 1).min(l.points.len());
    let pts = &l.points[a..b.max(a)];
    if pts.is_empty() {
        return;
    }
    let (min, max) = pts.iter().fold((f32::MAX, f32::MIN), |m, p| (m.0.min(p.1), m.1.max(p.1)));
    let avg = pts.iter().map(|p| p.1).sum::<f32>() / pts.len() as f32;
    let here = v.hover.and_then(|h| l.points.iter().min_by(|a, b| (a.0 - h).abs().total_cmp(&(b.0 - h).abs()))).copied();
    crate::parts::ends(
        ui,
        20.0,
        |ui| {
            ui.label(txt(&l.title, 13.0, t.ink2));
        },
        |ui| {
            let (value, what) = match here {
                Some(p) => (p.1, format!("at {}", clock(p.0))),
                None => (avg, "on average".into()),
            };
            ui.label(small(what));
            ui.label(strong((l.show)(value), 14.0));
        },
    );
    let (whole, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 76.0), Sense::click_and_drag());
    let plot = Rect::from_min_max(whole.min + vec2(LEFT, 6.0), whole.max - vec2(2.0, 18.0));
    let (lo, hi) = l.range.unwrap_or_else(|| {
        // Never so close that small wobbles look like drama.
        let room = (max - min).max(max.abs() * 0.12).max(1e-3);
        let mid = (max + min) / 2.0;
        let lo = if min >= 0.0 { (mid - room * 0.65).max(0.0) } else { mid - room * 0.65 };
        let s = step(room as f64 * 1.3, 2.0) as f32;
        ((lo / s).floor() * s, ((mid + room * 0.65) / s).ceil() * s)
    });
    let y = |x: f32| plot.bottom() - ((x - lo) / (hi - lo)).clamp(0.0, 1.0) * plot.height();
    time_axis(ui, v, plot, plot.bottom() + 3.0);
    value_axis(ui, plot, lo, hi, 2.0, l.show);
    let line: Vec<_> = pts.iter().map(|p| pos2(v.x(plot, p.0), y(p.1))).collect();
    let clip = ui.clip_rect();
    ui.set_clip_rect(clip.intersect(plot.expand2(vec2(0.0, 2.0))));
    wash(ui, &line.iter().map(|p| (p.x, p.y, plot.bottom())).collect::<Vec<_>>(), t.series[0].gamma_multiply(0.10));
    ui.painter().add(Shape::line(line, Stroke::new(2.0, t.series[0])));
    if let Some((value, name)) = l.limit.as_ref().filter(|x| x.0 >= lo && x.0 <= hi) {
        ui.painter().extend(Shape::dashed_line(&[pos2(plot.left(), y(*value)), pos2(plot.right(), y(*value))], Stroke::new(1.5, t.ink3), 6.0, 4.0));
        ui.painter().text(pos2(plot.right() - 2.0, y(*value) + 2.0), Align2::RIGHT_TOP, name, font(11.5), t.ink2);
    }
    if let Some(p) = here.filter(|p| p.0 >= v.from && p.0 <= v.to) {
        ui.painter().vline(v.x(plot, v.hover.unwrap_or(p.0)), plot.y_range(), Stroke::new(1.0, t.ink3));
        ui.painter().circle(pos2(v.x(plot, p.0), y(p.1)), 4.0, t.series[0], Stroke::new(2.0, t.card));
    }
    ui.set_clip_rect(clip);
    v.pointer(ui, plot, &resp);
}

/// Pairs of bars: this frame against an ordinary one.
pub fn pairs(ui: &mut Ui, rows: &[(&str, f32, f32)], names: (&str, &str)) {
    let t = t();
    let most = rows.iter().map(|r| r.1.max(r.2)).fold(1e-6, f32::max);
    ui.horizontal(|ui| {
        for (name, color) in [(names.0, t.series[0]), (names.1, t.quiet)] {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(r, 2, color);
            ui.label(txt(name, 13.0, t.ink2));
            ui.add_space(10.0);
        }
    });
    for (name, a, b) in rows {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let left = rect.left() + (rect.width() * 0.42).min(250.0);
        let room = rect.right() - left - 64.0;
        ui.painter().text(pos2(left - 12.0, rect.center().y), Align2::RIGHT_CENTER, *name, font(13.0), t.ink2);
        let bar = |y: f32, h: f32, v: f32, color: Color32| {
            let w = room * v / most;
            if w >= 0.5 {
                let r = Rect::from_min_size(pos2(left, y), vec2(w.max(2.0), h));
                // Round at the end of the bar, square where it starts.
                ui.painter().rect_filled(r, egui::CornerRadius { nw: 0, sw: 0, ne: 3, se: 3 }, color);
            }
            w
        };
        let w = bar(rect.top() + 5.0, 11.0, *a, t.series[0]);
        bar(rect.top() + 18.0, 6.0, *b, t.quiet);
        ui.painter().vline(left, rect.y_range(), Stroke::new(1.0, t.axis));
        ui.painter().text(pos2(left + w + 7.0, rect.top() + 10.5), Align2::LEFT_CENTER, ms(*a), FontId::new(12.5, semi()), t.ink);
        let (n1, n2) = names;
        r.on_hover_ui_at_pointer(|ui| {
            ui.label(strong(ms(*a), 15.0));
            ui.label(small(format!("{n1}: {name}")));
            ui.label(strong(ms(*b), 15.0));
            ui.label(small(n2));
        });
    }
}

/// The last seconds while recording.
pub fn live(ui: &mut Ui, recent: &[(f64, f32)], height: f32) {
    let t = t();
    let (whole, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let plot = Rect::from_min_max(whole.min + vec2(LEFT, 6.0), whole.max - vec2(2.0, 6.0));
    let Some(end) = recent.last().map(|p| p.0) else { return };
    let from = recent.first().map_or(end - 5.0, |p| p.0).min(end - 2.0);
    let worst = recent.iter().map(|p| p.1).fold(0.0, f32::max).max(10.0);
    let hi = ((worst * 1.1) as f64 / step(worst as f64, 3.0)).ceil() as f32 * step(worst as f64, 3.0) as f32;
    value_axis(ui, plot, 0.0, hi, 3.0, |x| if x == 0.0 { "0".into() } else { format!("{x:.0} ms") });
    let v = View { from, to: end, ..View::new(end) };
    let y = |m: f32| plot.bottom() - (m / hi).min(1.0) * plot.height();
    let line: Vec<_> = recent.iter().map(|p| pos2(v.x(plot, p.0), y(p.1))).collect();
    ui.painter().add(Shape::line(line, Stroke::new(1.6, t.series[0])));
}

/// A frame around something that can be chosen in a list.
pub fn outline(ui: &Ui, rect: Rect) {
    ui.painter().rect_stroke(rect, 8, Stroke::new(1.0, t().link), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_steps() {
        assert_eq!(step(100.0, 5.0), 20.0);
        assert_eq!(step(33.0, 4.0), 10.0);
        assert!((step(0.7, 5.0) - 0.2).abs() < 1e-9);
        assert_eq!(time_step(120.0, 8.0), 15.0);
        assert_eq!(time_step(7.0, 7.0), 1.0);
        assert_eq!(time_step(1.0, 10.0), 0.1);
    }

    #[test]
    fn letters_can_be_read_on_every_colour() {
        assert_eq!(ink_on(Color32::from_rgb(0x33, 0x8c, 0xed)), Color32::WHITE);
        assert_eq!(ink_on(Color32::from_rgb(0xee, 0x7f, 0xac)), Color32::from_rgb(11, 11, 11));
        assert_eq!(ink_on(Color32::from_rgb(0xd2, 0x8e, 0x05)), Color32::from_rgb(11, 11, 11));
    }

    #[test]
    fn going_to_a_moment() {
        let mut v = View::new(60.0);
        v.show(2.0, 5.0);
        assert_eq!((v.from, v.to), (0.0, 10.0));
        v.show(59.0, 5.0);
        assert_eq!((v.from, v.to), (50.0, 60.0));
        v.show(30.0, 500.0);
        assert!(v.is_whole());
        // Everything stays inside of a very short recording.
        let mut v = View::new(3.0);
        v.show(1.0, 5.0);
        assert!(v.is_whole());
    }

    #[test]
    fn no_spike_is_lost_when_squeezed() {
        let v = View::new(100.0);
        let plot = Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 100.0));
        let mut f: Vec<Frame> = (0..20_000).map(|i| Frame { t: i as f64 * 0.005, ms: 5.0, ..Default::default() }).collect();
        f[7777].ms = 88.0;
        let c = squeeze(&v, plot, &f, |f| f.ms);
        assert!(c.len() <= 501, "{}", c.len());
        assert_eq!(c.iter().filter(|c| c.1 == 88.0).count(), 1);
    }
}
