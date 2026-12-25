//! Saving a recording for others: as a page for the browser, as a table, or as it is.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use fd_core::model::Recording;
use fd_core::report::{Report, Severity, cause_label};
use fd_win::util::local_time;

use crate::pages::report::{number_rows, rate};
use crate::chart::ink_on;
use crate::parts::{clock, length, ms};
use crate::store::pack;
use crate::theme::limit_look;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Page,
    Table,
    Data,
}

/// Puts the file into the Downloads folder and says where.
pub fn save(w: What, r: &Recording, rep: &Report) -> Result<PathBuf, String> {
    save_in(&fd_win::desk::downloads(), w, r, rep)
}

pub fn save_in(folder: &Path, w: What, r: &Recording, rep: &Report) -> Result<PathBuf, String> {
    let (bytes, ending) = match w {
        What::Page => (html(r, rep).into_bytes(), "html"),
        What::Table => (csv(r).into_bytes(), "csv"),
        What::Data => (pack(&anonymous(r, &std::env::var("USERNAME").unwrap_or_default())?)?, "fdrec"),
    };
    let p = free_name(folder, &file_name(r), ending);
    std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
    Ok(p)
}

fn file_name(r: &Recording) -> String {
    let (day, time) = local_time(r.started);
    let s: String = format!("{} {day} {time}", r.game.name()).chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '-' }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect()
}

fn free_name(folder: &Path, name: &str, ending: &str) -> PathBuf {
    let mut p = folder.join(format!("{name}.{ending}"));
    let mut n = 2;
    while p.exists() {
        p = folder.join(format!("{name} ({n}).{ending}"));
        n += 1;
    }
    p
}

/// Paths carry the name of the Windows account, which is nobody's business.
fn anonymous(r: &Recording, user: &str) -> Result<Recording, String> {
    let text = serde_json::to_string(r).map_err(|e| e.to_string())?;
    if user.len() < 2 {
        return Ok(r.clone());
    }
    let from = format!(r"\\users\\{}\\", user.to_lowercase());
    let low = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(i) = low[at..].find(&from).map(|i| i + at) {
        out.push_str(&text[at..i]);
        out.push_str(r"\\Users\\player\\");
        at = i + from.len();
    }
    out.push_str(&text[at..]);
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

fn csv(r: &Recording) -> String {
    let mut s = String::from("time_s,frame_time_ms,time_on_card_ms,time_in_present_ms,delay_to_screen_ms,time_on_screen_ms,shown,way_to_screen,sync,tearing\r\n");
    for f in &r.frames {
        let _ = write!(
            s,
            "{:.6},{:.3},{:.3},{:.3},{:.3},{:.3},{},{},{},{}\r\n",
            f.t,
            f.ms,
            f.gpu_ms,
            f.present_ms,
            f.latency_ms,
            f.shown_ms,
            !f.dropped as u8,
            f.mode.label(),
            f.sync,
            f.tearing as u8
        );
    }
    s
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The chart colours, light and dark. See `theme.rs`.
const COLORS: [(&str, &str); 7] =
    [("#257de0", "#338ced"), ("#f47230", "#e76624"), ("#00b894", "#00a888"), ("#f2a600", "#d28e05"), ("#ee7fac", "#e24d8b"), ("#aab2bc", "#56606e"), ("#e7eaee", "#262c35")];

const STYLE: &str = r#"
*{box-sizing:border-box}
body{margin:0;background:var(--page);color:var(--ink2);font:15px/1.5 "Segoe UI",system-ui,sans-serif}
main{max-width:980px;margin:0 auto;padding:36px 20px 60px}
h1{font-size:26px;margin:0;color:var(--ink)} h2{font-size:18px;margin:30px 0 10px;color:var(--ink)} h3{font-size:16px;margin:0;color:var(--ink)}
.small{color:var(--ink3);font-size:13px} .card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:18px 20px;margin:10px 0}
.head{border-left:5px solid var(--mark)} .head b{font-size:22px;color:var(--ink);display:block;font-weight:600}
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:12px} .tiles .card{margin:0}
.tiles b{font-size:28px;color:var(--ink);font-weight:600} .tag{font-size:12px;border:1px solid var(--mark);color:var(--ink);border-radius:10px;padding:1px 9px;margin-left:10px;font-weight:400;white-space:nowrap}
.bar{display:flex;gap:2px;height:28px} .bar div{border-radius:4px;overflow:hidden;font-size:13px;line-height:28px;padding-left:9px;font-weight:600}
.legend span{display:inline-block;margin:8px 18px 0 0;font-size:13.5px} .legend i{display:inline-block;width:10px;height:10px;border-radius:2px;margin-right:6px}
ul,ol{margin:6px 0 0;padding-left:22px} table{border-collapse:collapse;width:100%} th{font-weight:400;color:var(--ink3);text-align:left;font-size:13px} td,th{padding:4px 14px 4px 0;vertical-align:top} td{color:var(--ink)} td:first-child{white-space:nowrap}
.pc{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:20px} .pc td:first-child{color:var(--ink3)}
svg{display:block;width:100%;height:auto} svg text{font:12px "Segoe UI",system-ui,sans-serif;fill:var(--ink3)} svg .num{fill:var(--ink);font-weight:600}
.scroll{max-height:420px;overflow:auto}
"#;

fn color(i: usize) -> String {
    format!("var(--c{})", i.min(6))
}

/// The frame times as a drawing. Every column shows the longest and the shortest frame in it.
fn chart(r: &Recording, rep: &Report) -> String {
    const W: f32 = 940.0;
    const H: f32 = 250.0;
    const L: f32 = 52.0;
    const TOP: f32 = 22.0;
    const BOTTOM: f32 = 212.0;
    let end = r.seconds.max(0.1);
    let x = |t: f64| L + (t / end) as f32 * (W - L - 4.0);
    let usual = rep.stats.median_ms.max(1.0);
    let worst = r.frames.iter().map(|f| f.ms).fold(0.0, f32::max);
    let top = worst.min((usual * 7.0).max(50.0)).max(usual * 2.0) * 1.05;
    let step = [2.0f32, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0].into_iter().find(|s| top / s <= 6.0).unwrap_or(1000.0);
    let hi = (top / step).ceil() * step;
    let y = |m: f32| BOTTOM - (m / hi).min(1.0) * (BOTTOM - TOP);
    let mut s = format!(r#"<svg viewBox="0 0 {W} {H}" role="img" aria-label="Frame times over the whole recording">"#);
    let mut v = 0.0;
    while v <= hi * 1.001 {
        let _ = write!(s, r#"<path d="M{L} {0:.1}H{1}" stroke="var(--line)"/><text x="{2}" y="{3:.1}" text-anchor="end">{4}</text>"#, y(v), W - 4.0, L - 8.0, y(v) + 4.0, if v == 0.0 { "0".into() } else { format!("{v:.0} ms") });
        v += step;
    }
    let every = [1.0f64, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0].into_iter().find(|s| end / s <= 10.0).unwrap_or(600.0);
    let mut at = 0.0;
    while at <= end {
        let anchor = if at == 0.0 {
            "start"
        } else if x(at) > W - 18.0 {
            "end"
        } else {
            "middle"
        };
        let _ = write!(s, r#"<text x="{:.1}" y="{:.1}" text-anchor="{anchor}">{}</text>"#, x(at), H - 4.0, clock(at + 0.001));
        at += every;
    }
    // Parts that do not count.
    for (a, b) in &rep.away {
        let (a, b) = (x(*a), x(b.min(end)));
        let _ = write!(s, r#"<rect x="{a:.1}" y="{TOP}" width="{:.1}" height="{}" fill="var(--ink3)" fill-opacity=".13"/>"#, b - a, BOTTOM - TOP);
        if b - a > 80.0 {
            let _ = write!(s, r#"<text x="{:.1}" y="14" text-anchor="middle">not in front</text>"#, (a + b) / 2.0);
        }
    }
    // Longest and shortest frame per column.
    let mut cols: Vec<(f32, f32, f32)> = Vec::new();
    for f in &r.frames {
        let px = x(f.t);
        match cols.last_mut() {
            Some(c) if px - c.0 < 1.0 => (c.1, c.2) = (c.1.max(f.ms), c.2.min(f.ms)),
            _ => cols.push((px, f.ms, f.ms)),
        }
    }
    if !cols.is_empty() {
        let up: String = cols.iter().map(|c| format!("{:.1} {:.1} ", c.0, y(c.1))).collect();
        let down: String = cols.iter().rev().map(|c| format!("{:.1} {:.1} ", c.0, y(c.2))).collect();
        let _ = write!(s, r#"<polygon points="{up}{down}" fill="{0}" fill-opacity=".3"/><polyline points="{up}" fill="none" stroke="{0}" stroke-width="1.4" stroke-linejoin="round"/>"#, color(0));
    }
    // What set the pace.
    let mut from = 0.0;
    for m in &rep.limits.moments {
        let (a, b) = (x(from), x(m.t.min(end)));
        let _ = write!(s, r#"<rect x="{a:.1}" y="{:.1}" width="{:.1}" height="8" fill="{}"/>"#, BOTTOM + 6.0, (b - a).max(0.5), color(limit_look(m.limit).0));
        from = m.t;
    }
    let mut taken: Vec<f32> = Vec::new();
    let mut list: Vec<_> = rep.stutters.iter().collect();
    list.sort_by(|a, b| b.worst_ms.total_cmp(&a.worst_ms));
    for (i, u) in list.iter().enumerate() {
        let c = x(u.t);
        let _ = write!(s, r#"<path d="M{:.1} 6h10l-5 9z" fill="var(--serious)"><title>{} at {}: {}</title></path>"#, c - 5.0, ms(u.worst_ms), clock(u.t), esc(&cause_label(u.cause())));
        let room = list.iter().map(|u| x(u.t)).chain([W]).all(|o| o < c + 1.0 || o > c + 56.0);
        if i < 12 && taken.len() < 6 && taken.iter().all(|o| (o - c).abs() > 74.0) && room {
            let _ = write!(s, r#"<text class="num" x="{:.1}" y="14">{}</text>"#, c + 9.0, ms(u.worst_ms));
            taken.push(c);
        }
    }
    s.push_str("</svg>");
    s
}

pub fn html(r: &Recording, rep: &Report) -> String {
    let (day, time) = local_time(r.started);
    let mut h = String::with_capacity(200_000);
    let name = esc(&r.game.name());
    let set = |dark: bool| -> String {
        let c: String = COLORS
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let c = if dark { c.1 } else { c.0 };
                // Letters on this colour.
                let ink = egui::Color32::from_hex(c).map_or("#fff", |c| if ink_on(c) == egui::Color32::WHITE { "#fff" } else { "#0b0b0b" });
                format!("--c{i}:{c};--t{i}:{ink};")
            })
            .collect();
        let rest = if dark {
            "--page:#0f1216;--card:#171b22;--line:#272e38;--ink:#eef1f5;--ink2:#aab3bf;--ink3:#8691a0;--serious:#f18a59;"
        } else {
            "--page:#f3f5f8;--card:#fff;--line:#dfe3e9;--ink:#16191d;--ink2:#4d5661;--ink3:#68727e;--serious:#f18a59;"
        };
        c + rest
    };
    let _ = write!(
        h,
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{name}: {}</title><style>:root{{color-scheme:light dark;{}}}@media(prefers-color-scheme:dark){{:root{{{}}}}}{STYLE}</style><main>",
        esc(&rep.headline),
        set(false),
        set(true)
    );
    let mark = |s: Severity| match s {
        Severity::High => ("#dc3c3d", "Serious"),
        Severity::Medium => ("#f18a59", "Noticeable"),
        Severity::Low => ("#fbb315", "Small"),
        Severity::Info => ("#338ced", "Good to know"),
        Severity::Good => ("#0aac23", "Good"),
    };
    let mut line = vec![format!("{day}, {time}"), format!("{} long", length(r.seconds))];
    if r.game.width > 0 {
        line.push(format!("{} × {}", r.game.width, r.game.height));
    }
    if !r.game.api.is_empty() {
        line.push(r.game.api.clone());
    }
    let _ = write!(h, "<h1>{name}</h1><div class=small>{}</div>", esc(&line.join(" · ")));
    let _ = write!(h, "<div class=\"card head\" style=\"--mark:{}\"><b>{}</b>{}{}</div>", mark(rep.severity).0, esc(&rep.headline), esc(&rep.summary), rep.notes.iter().map(|n| format!("<div class=small style=\"margin-top:8px\">{}</div>", esc(n))).collect::<String>());
    let s = &rep.stats;
    h.push_str("<div class=tiles>");
    for (n, v, u, under) in [
        ("Average", format!("{:.0}", s.fps), "FPS", "over the whole recording".to_string()),
        ("Slowest moments", format!("{:.0}", s.low1), "FPS", "the slowest 1% of all frames".into()),
        ("Stutters", rep.stutters.len().to_string(), "", rate(rep.stutters.len(), s.seconds)),
        ("Usual frame", format!("{:.1}", s.median_ms), "ms", "time between two pictures".into()),
    ] {
        let _ = write!(h, "<div class=card>{n}<br><b>{v}</b> {u}<div class=small>{under}</div></div>");
    }
    h.push_str("</div>");

    let mut parts: Vec<(usize, &str, f32)> = Vec::new();
    for (l, share) in rep.limits.shares.iter().filter(|x| x.1 >= 0.005) {
        let k = limit_look(Some(*l));
        match parts.iter_mut().find(|p| p.0 == k.0) {
            Some(p) => p.2 += share,
            None => parts.push((k.0, k.1, *share)),
        }
    }
    parts.sort_by_key(|p| p.0);
    let sum: f32 = parts.iter().map(|p| p.2).sum();
    if sum > 0.0 {
        h.push_str("<h2>What set the pace</h2><div class=card><div class=bar>");
        for (i, _, v) in &parts {
            let p = v / sum * 100.0;
            let _ = write!(h, "<div style=\"flex:{p:.1} 0 0;background:{};color:var(--t{})\">{}</div>", color(*i), i.min(&6), if p >= 6.0 { format!("{p:.0}%") } else { String::new() });
        }
        h.push_str("</div><div class=legend>");
        for (i, n, v) in &parts {
            let _ = write!(h, "<span><i style=\"background:{}\"></i>{n} {:.0}%</span>", color(*i), (v / sum * 100.0).max(1.0));
        }
        h.push_str("</div></div>");
    }

    if !rep.findings.is_empty() {
        h.push_str("<h2>What was found</h2>");
        for f in &rep.findings {
            let (c, word) = mark(f.severity);
            let _ = write!(h, "<div class=card style=\"--mark:{c}\"><h3>{}<span class=tag>{word}</span></h3>{}", esc(&f.title), esc(&f.text));
            if !f.fixes.is_empty() {
                h.push_str("<p style=\"margin:10px 0 0;color:var(--ink)\">What helps</p><ol>");
                f.fixes.iter().for_each(|x| {
                    let _ = write!(h, "<li>{}</li>", esc(&x.text));
                });
                h.push_str("</ol>");
            }
            if !f.evidence.is_empty() {
                h.push_str("<p style=\"margin:10px 0 0;color:var(--ink)\">What was measured</p><ul class=small>");
                f.evidence.iter().for_each(|x| {
                    let _ = write!(h, "<li>{}</li>", esc(x));
                });
                h.push_str("</ul>");
            }
            h.push_str("</div>");
        }
    }
    let _ = write!(h, "<h2>Every frame</h2><div class=card><div class=small>Time between frames. Lower and flatter is better. Triangles are stutters, the strip below shows what set the pace.</div>{}</div>", chart(r, rep));
    if !rep.stutters.is_empty() {
        h.push_str("<h2>Stutters</h2><div class=\"card scroll\"><table><tr><th>When<th>Took<th>Usually<th>Because of</tr>");
        for u in &rep.stutters {
            let _ = write!(h, "<tr><td>{}{}<td>{}<td>{}<td>{}</tr>", clock(u.t), if u.marked { " (marked)" } else { "" }, ms(u.worst_ms), ms(u.normal_ms), esc(&cause_label(u.cause())));
        }
        h.push_str("</table></div>");
    }
    let (a, b) = number_rows(r, rep);
    h.push_str("<h2>Figures and PC</h2><div class=\"card pc\">");
    for rows in [a, b] {
        h.push_str("<table>");
        for (k, v) in rows.iter().filter(|x| !x.1.is_empty()) {
            let _ = write!(h, "<tr><td>{k}<td>{}</tr>", esc(v));
        }
        h.push_str("</table>");
    }
    let _ = write!(h, "</div><p class=small>Measured with {} {}.</p></main></html>", crate::NAME, env!("CARGO_PKG_VERSION"));
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use fd_core::model::{Breakdown, FileUse, Frame, GameInfo, Spike};

    fn sample() -> Recording {
        let mut t = 0.0;
        let frames = (0..1200)
            .map(|i| {
                let ms = if i % 300 == 299 { 90.0 } else { 10.0 };
                t += ms as f64 / 1000.0;
                Frame { t, ms, ..Default::default() }
            })
            .collect();
        Recording {
            started: 1_798_000_000,
            seconds: t,
            game: GameInfo { exe: "Game.exe".into(), title: "A <b>\"game\"</b> & more".into(), ..Default::default() },
            frames,
            spikes: vec![Spike { t: 3.0, ms: 90.0, b: Breakdown { files: vec![FileUse { path: r"C:\Users\Jo Doe\AppData\x.pak".into(), ..Default::default() }], ..Default::default() }, ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn names_of_people_stay_out() {
        let r = anonymous(&sample(), "jo doe").unwrap();
        assert_eq!(r.spikes[0].b.files[0].path, r"C:\Users\player\AppData\x.pak");
        assert_eq!(r.frames.len(), 1200);
    }

    #[test]
    fn a_page_cannot_be_broken_by_a_title() {
        let r = sample();
        let h = html(&r, &fd_core::report::diagnose(&r));
        assert!(!h.contains("<b>\"game\""));
        assert!(h.contains("&lt;b&gt;"));
        assert!(h.ends_with("</html>"));
        assert_eq!(h.matches("<svg").count(), h.matches("</svg>").count());
        assert!(!h.contains("NaN") && !h.contains("inf"));
    }

    #[test]
    fn tables_have_a_line_per_frame() {
        let r = sample();
        assert_eq!(csv(&r).lines().count(), 1201);
        assert!(!file_name(&r).contains(['<', '>', '"', ':', '\\', '/', '|', '?', '*']));
    }
}
