//! The check-up: what about this PC and its settings holds games back.

use std::collections::BTreeSet;

use egui::Ui;
use fd_core::checkup::{Check, Status, Times};
use fd_core::model::SystemInfo;
use fd_core::report::{Action, Setting, short_card};

use crate::app::App;
use crate::jobs::Jobs;
use crate::pages::report::action_words;
use crate::parts::{self, Kind, body, button_sized, card, card_with, icon, page, section, sign, small, status_look, strong, txt};
use crate::theme::t;

#[derive(Default)]
pub struct Checkup {
    system: Option<SystemInfo>,
    checks: Vec<Check>,
    busy: bool,
    asked: bool,
    good: bool,
    /// Findings whose whole list is shown.
    long: BTreeSet<String>,
}

impl Checkup {
    pub fn start(&mut self, jobs: &Jobs) {
        self.asked = true;
        if !self.busy {
            self.busy = true;
            jobs.checkup();
        }
    }

    pub fn done(&mut self, d: (SystemInfo, Vec<Check>)) {
        self.busy = false;
        self.system = Some(d.0);
        self.checks = d.1;
        self.asked = true;
    }

    #[cfg(debug_assertions)]
    pub fn unfold(&mut self) {
        self.good = true;
        self.long = ["stops", "display-reset", "disk-error", "hardware-error"].map(String::from).into();
    }
}

pub fn setting_name(s: Setting) -> &'static str {
    match s {
        Setting::GameMode => "Game Mode switched on",
        Setting::BackgroundRecording => "Recording in the background switched off",
        Setting::BalancedPlan => "Power plan changed to balanced",
        Setting::FullSpeed => "Processor allowed to run at full speed",
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    if !app.checkup.asked {
        app.checkup.start(&app.jobs);
    }
    let mut act: Option<Action> = None;
    let mut back: Option<Setting> = None;
    let mut again = false;
    let changed: Vec<Setting> = app.set.changed.iter().map(|b| b.setting).collect();
    let c = &mut app.checkup;
    page(ui, "checkup", |ui| {
        let t = t();
        parts::ends(
            ui,
            38.0,
            |ui| {
                ui.label(strong("PC check-up", 26.0));
            },
            |ui| {
                if c.busy {
                    ui.add(egui::Spinner::new().size(20.0).color(t.link));
                    ui.label(body("Checking"));
                } else if button_sized(ui, Kind::Normal, sign::REFRESH, "Check again", 32.0, 13.5).clicked() {
                    again = true;
                }
            },
        );
        ui.label(body("Windows settings, drivers, hardware and background programs that can slow games down. Nothing is changed unless you press a button."));
        ui.add_space(12.0);
        if c.checks.is_empty() {
            card(ui, |ui| {
                parts::middle(ui, 180.0, |ui| {
                    ui.add_space(60.0);
                    ui.label(strong("Looking at your PC", 18.0));
                    ui.label(body("This takes a few seconds."));
                });
            });
            return;
        }
        overview(c, ui);
        if !changed.is_empty() {
            section(ui, "Changed by Frame Doctor");
            card(ui, |ui| {
                for s in &changed {
                    parts::ends(
                        ui,
                        32.0,
                        |ui| {
                            ui.label(txt(setting_name(*s), 14.0, t.ink));
                        },
                        |ui| {
                            if button_sized(ui, Kind::Normal, sign::UNDO, "Put it back", 28.0, 13.0).clicked() {
                                back = Some(*s);
                            }
                        },
                    );
                }
            });
        }
        let list = c.checks.clone();
        for (head, want) in [("Worth fixing", [Status::Bad, Status::Warn]), ("Could be a little better", [Status::Tip, Status::Tip])] {
            let mut some: Vec<&Check> = list.iter().filter(|x| want.contains(&x.status)).collect();
            if some.is_empty() {
                continue;
            }
            some.sort_by_key(|x| std::cmp::Reverse(x.status));
            section(ui, head);
            for x in some {
                if let Some(a) = one(ui, x, &mut c.long) {
                    act = Some(a);
                }
                ui.add_space(8.0);
            }
        }
        let good: Vec<&Check> = list.iter().filter(|x| x.status == Status::Good).collect();
        if !good.is_empty() {
            ui.add_space(14.0);
            card(ui, |ui| {
                parts::fold(ui, &mut c.good, &format!("{} things are fine", good.len()), "");
                if c.good {
                    ui.add_space(4.0);
                    for x in good {
                        ui.horizontal_top(|ui| {
                            parts::lead(ui, sign::CHECK, 13.0, t.good_text);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(txt(&x.title, 14.0, t.ink));
                                ui.label(small(&x.text));
                                ui.add_space(4.0);
                            });
                        });
                    }
                }
            });
        }
        if let Some(y) = &c.system {
            section(ui, "Your PC");
            card(ui, |ui| parts::facts(ui, "pc", &pc_rows(y)));
        }
    });
    if again {
        app.checkup.start(&app.jobs);
    }
    if let Some(s) = back {
        app.change_back(s);
    }
    if let Some(a) = act {
        app.act(&a);
    }
}

fn overview(c: &Checkup, ui: &mut Ui) {
    let t = t();
    let n = |s: Status| c.checks.iter().filter(|x| x.status == s).count();
    let (bad, warn, tips, good) = (n(Status::Bad), n(Status::Warn), n(Status::Tip), n(Status::Good));
    let (s, color, head) = match bad + warn {
        0 => (sign::DONE, t.good, "Your PC is well set up for games".to_string()),
        1 => (sign::WARNING, if bad > 0 { t.bad } else { t.warn }, "One thing is worth fixing".into()),
        k => (sign::WARNING, if bad > 0 { t.bad } else { t.warn }, format!("{k} things are worth fixing")),
    };
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(icon(s, 30.0, color));
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(strong(head, 20.0));
                let mut v = vec![format!("{} checks", bad + warn + tips + good), format!("{good} fine")];
                if tips > 0 {
                    v.push(format!("{tips} tip{}", if tips == 1 { "" } else { "s" }));
                }
                ui.label(body(v.join(", ")));
            });
        });
    });
}

/// When it happened: the newest few, or all of them.
fn times(ui: &mut Ui, id: &str, times: &Times, long: &mut BTreeSet<String>) {
    const FEW: usize = 5;
    let t = t();
    let all = times.rows.len();
    // A button for one more line would only take its place.
    let shown = if long.contains(id) || all <= FEW + 1 { all } else { FEW };
    ui.add_space(6.0);
    egui::Grid::new((id, "times")).num_columns(times.head.len()).spacing([28.0, 5.0]).show(ui, |ui| {
        for h in &times.head {
            ui.label(small(h));
        }
        ui.end_row();
        for row in &times.rows[..shown] {
            for (i, cell) in row.iter().enumerate() {
                let text = txt(cell, 13.5, if i == 0 { t.ink } else { t.ink2 });
                ui.add(if i + 1 == row.len() { egui::Label::new(text).wrap() } else { egui::Label::new(text).extend() });
            }
            ui.end_row();
        }
    });
    if shown < all {
        if parts::link(ui, &format!("Show all {all}")).clicked() {
            long.insert(id.to_string());
        }
    } else if all > FEW + 1 && parts::link(ui, "Show fewer").clicked() {
        long.remove(id);
    }
    ui.add_space(4.0);
}

fn one(ui: &mut Ui, x: &Check, long: &mut BTreeSet<String>) -> Option<Action> {
    let t = t();
    let mut act = None;
    let (s, color, word) = status_look(x.status);
    card_with(ui, 16, t.card, |ui| {
        ui.horizontal_top(|ui| {
            parts::lead(ui, s, 19.0, color).on_hover_text(word);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                parts::ends(
                    ui,
                    22.0,
                    |ui| {
                        ui.add(egui::Label::new(strong(&x.title, 15.5)).truncate());
                    },
                    |ui| {
                        ui.label(small(x.group.label()));
                    },
                );
                ui.label(body(&x.text));
                if !x.times.rows.is_empty() {
                    times(ui, &x.id, &x.times, long);
                }
                for f in &x.fixes {
                    ui.horizontal_top(|ui| {
                        parts::lead(ui, sign::TIP, 14.0, t.link);
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            ui.label(txt(&f.text, 14.0, t.ink));
                            if let Some(a) = &f.action
                                && button_sized(ui, Kind::Normal, "", action_words(a), 28.0, 13.0).clicked()
                            {
                                act = Some(a.clone());
                            }
                        });
                    });
                }
            });
        });
    });
    act
}

fn pc_rows(y: &SystemInfo) -> Vec<(&'static str, String)> {
    let mut v = vec![("Processor", format!("{}, {} cores, {} threads", y.cpu, y.cores, y.threads))];
    for g in &y.gpus {
        v.push(("Graphics card", format!("{} with {:.0} GB, driver {}", short_card(&g.name), g.vram_mb / 1024.0, g.driver)));
    }
    v.push(("RAM", if y.ram_gb > 0.0 { format!("{:.0} GB {} at {:.0} MT/s", y.ram_gb, y.ram_type, y.ram_mhz) } else { String::new() }));
    v.push(("Mainboard", y.board.clone()));
    v.push(("Windows", y.windows.clone()));
    for d in &y.displays {
        v.push(("Screen", format!("{} × {} at {:.0} Hz", d.width, d.height, d.hz)));
    }
    v
}
