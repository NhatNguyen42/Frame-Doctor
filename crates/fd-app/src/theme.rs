//! Colours, fonts and spacing. The chart colours were checked for colour-blind readers on exactly
//! these backgrounds.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, Vec2};
use fd_core::limits::Limit;

pub struct Theme {
    pub dark: bool,
    pub page: Color32,
    pub rail: Color32,
    pub card: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    /// Text: most important, normal, least important.
    pub ink: Color32,
    pub ink2: Color32,
    pub ink3: Color32,
    pub grid: Color32,
    pub axis: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    /// The accent as a text colour.
    pub link: Color32,
    /// Blue, orange, aqua, yellow, magenta. Each stands for one thing everywhere in the app.
    pub series: [Color32; 5],
    pub quiet: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub serious: Color32,
    pub bad: Color32,
    pub good_text: Color32,
    pub bad_text: Color32,
}

const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const DARK: Theme = Theme {
    dark: true,
    page: c(0x0f1216),
    rail: c(0x12161b),
    card: c(0x171b22),
    raised: c(0x222934),
    hover: c(0x2b3441),
    line: c(0x272e38),
    ink: c(0xeef1f5),
    ink2: c(0xaab3bf),
    ink3: c(0x8691a0),
    grid: c(0x262c35),
    axis: c(0x3b434f),
    accent: c(0x2370cd),
    accent_hover: c(0x2f80e0),
    link: c(0x6aabf1),
    series: [c(0x338ced), c(0xe76624), c(0x00a888), c(0xd28e05), c(0xe24d8b)],
    quiet: c(0x56606e),
    good: c(0x0aac23),
    warn: c(0xfbb315),
    serious: c(0xf18a59),
    bad: c(0xdc3c3d),
    good_text: c(0x53c556),
    bad_text: c(0xf08a86),
};

const LIGHT: Theme = Theme {
    dark: false,
    page: c(0xf3f5f8),
    rail: c(0xffffff),
    card: c(0xffffff),
    raised: c(0xeef1f5),
    hover: c(0xe2e7ee),
    line: c(0xdfe3e9),
    ink: c(0x16191d),
    ink2: c(0x4d5661),
    ink3: c(0x68727e),
    grid: c(0xe7eaee),
    axis: c(0xc2c8cf),
    accent: c(0x2370cd),
    accent_hover: c(0x1b64be),
    link: c(0x1757ac),
    series: [c(0x257de0), c(0xf47230), c(0x00b894), c(0xf2a600), c(0xee7fac)],
    quiet: c(0xaab2bc),
    good: c(0x0aac23),
    warn: c(0xfbb315),
    serious: c(0xf18a59),
    bad: c(0xdc3c3d),
    good_text: c(0x006c10),
    bad_text: c(0xb3261e),
};

static IS_LIGHT: AtomicBool = AtomicBool::new(false);

/// The colours in use.
pub fn t() -> &'static Theme {
    if IS_LIGHT.load(Relaxed) { &LIGHT } else { &DARK }
}

/// What sets the pace, in the order of the chart colours. Both processor limits share one colour:
/// they are the same part of the PC.
pub fn limit_look(l: Option<Limit>) -> (usize, &'static str, Color32) {
    let t = t();
    match l {
        Some(Limit::Gpu) => (0, "Graphics card", t.series[0]),
        Some(Limit::Cpu | Limit::CpuAll) => (1, "Processor", t.series[1]),
        Some(Limit::Cap) => (2, "Frame limit", t.series[2]),
        Some(Limit::Disk | Limit::Memory) => (3, "Disk or memory", t.series[3]),
        Some(Limit::Background) => (4, "Other programs", t.series[4]),
        Some(Limit::Waiting) => (5, "Waiting", t.quiet),
        None => (6, "Not in the game", t.grid),
    }
}

pub fn semi() -> FontFamily {
    FontFamily::Name("semi".into())
}

pub fn icons() -> FontFamily {
    FontFamily::Name("icons".into())
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

/// The fonts of Windows itself, read from its folder. Without them egui's own font is used.
pub fn load_fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let dir = format!(r"{}\Fonts", fd_win::prep::windows_dir());
    let mut read = |name: &str, files: &[&str]| -> bool {
        let Some(b) = files.iter().find_map(|x| std::fs::read(format!(r"{dir}\{x}")).ok()) else { return false };
        f.font_data.insert(name.into(), Arc::new(FontData::from_owned(b)));
        true
    };
    let has = [
        ("segoe", read("segoe", &["segoeui.ttf"])),
        ("segoe-semi", read("segoe-semi", &["seguisb.ttf", "segoeuib.ttf"])),
        ("segoe-icons", read("segoe-icons", &["SegoeIcons.ttf", "segmdl2.ttf"])),
        ("consolas", read("consolas", &["consola.ttf"])),
    ];
    let usual = f.families[&FontFamily::Proportional].clone();
    let with = |first: &str| -> Vec<String> {
        let own = has.iter().filter(|h| h.0 == first && h.1).map(|h| h.0.to_string());
        own.chain(usual.iter().cloned()).collect()
    };
    let (body, bold, icon) = (with("segoe"), with("segoe-semi"), with("segoe-icons"));
    f.families.insert(FontFamily::Proportional, body);
    f.families.insert(semi(), bold);
    f.families.insert(icons(), icon);
    if has[3].1 {
        f.families.get_mut(&FontFamily::Monospace).unwrap().insert(0, "consolas".into());
    }
    ctx.set_fonts(f);
}

pub fn apply(ctx: &egui::Context, light: bool) {
    IS_LIGHT.store(light, Relaxed);
    let t = t();
    ctx.set_theme(if light { egui::ThemePreference::Light } else { egui::ThemePreference::Dark });
    ctx.all_styles_mut(|s| {
        s.visuals = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
        let v = &mut s.visuals;
        v.panel_fill = t.page;
        v.window_fill = t.card;
        v.window_stroke = Stroke::new(1.0, t.line);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = t.raised;
        v.faint_bg_color = t.raised;
        v.hyperlink_color = t.link;
        v.selection.bg_fill = t.accent;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.override_text_color = None;
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(7);
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.ink2);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, t.ink);
        v.widgets.inactive.weak_bg_fill = t.raised;
        v.widgets.inactive.bg_fill = t.raised;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, t.line);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, t.ink);
        v.widgets.hovered.weak_bg_fill = t.hover;
        v.widgets.hovered.bg_fill = t.hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.axis);
        v.widgets.active.fg_stroke = Stroke::new(1.0, t.ink);
        v.widgets.active.weak_bg_fill = t.hover;
        v.widgets.active.bg_fill = t.hover;
        v.widgets.active.bg_stroke = Stroke::new(1.0, t.accent);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.window_margin = Margin::same(20);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.tooltip_width = 380.0;
        s.interaction.tooltip_delay = 0.25;
        s.text_styles = [
            (egui::TextStyle::Small, font(12.0)),
            (egui::TextStyle::Body, font(14.0)),
            (egui::TextStyle::Button, font(14.0)),
            (egui::TextStyle::Heading, FontId::new(20.0, semi())),
            (egui::TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
    });
}
