//! The first page: press start, play, come back.

use egui::{Align, Layout, Ui, vec2};

use crate::app::App;
use crate::chart;
use crate::engine::{Ask, Game, Phase, State};
use crate::parts::{self, Kind, body, button, button_sized, card, clock, columns, icon, link, middle, ms, page, section, sign, small, strong, txt};
use crate::theme::t;

#[derive(Default)]
pub struct Home {
    /// The list of programs is open, to pick the game by hand.
    picking: bool,
}

const LENGTHS: [(u32, &str); 4] = [(60, "1 minute"), (120, "2 minutes"), (300, "5 minutes"), (0, "Until I stop")];

pub fn show(app: &mut App, ui: &mut Ui) {
    let s = app.engine.state.lock().unwrap().clone();
    page(ui, "home", |ui| {
        app.rights(ui);
        match s.phase {
            Phase::Opening | Phase::Watching => ready(app, ui, &s),
            Phase::Armed | Phase::Starting => armed(app, ui, &s),
            Phase::Recording => recording(app, ui, &s),
            Phase::Working => {
                card(ui, |ui| {
                    middle(ui, 260.0, |ui| {
                        ui.add_space(80.0);
                        ui.add(egui::Spinner::new().size(36.0).color(t().link));
                        ui.add_space(14.0);
                        ui.label(strong("Putting the report together", 20.0));
                        ui.label(body("This takes a few seconds."));
                    });
                });
            }
        }
    });
}

/// Reminds of what a game prep has changed.
fn still_changed(app: &mut App, ui: &mut Ui) {
    let changes = app.jobs.changes();
    if changes.is_empty() || app.prep.busy {
        return;
    }
    let t = t();
    parts::card_with(ui, 14, t.raised, |ui| {
        parts::ends(
            ui,
            36.0,
            |ui| {
                parts::lead(ui, sign::BOLT, 18.0, t.link);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(txt("Your PC is set up for a game", 14.0, t.ink));
                    let (day, time) = fd_win::util::local_time(changes.since);
                    ui.label(small(format!("{}, since {day}, {time}", changes.summary())));
                });
            },
            |ui| {
                if button(ui, Kind::Normal, sign::UNDO, "Put everything back").clicked() {
                    app.prep.busy = true;
                    app.prep.steps.clear();
                    app.jobs.undo(true);
                }
            },
        );
    });
    ui.add_space(12.0);
}

fn ready(app: &mut App, ui: &mut Ui, s: &State) {
    let t = t();
    parts::title(ui, "Find out why your game lags", "Play for a moment while Frame Doctor watches. Then it tells you what slows the game down and what helps.");
    still_changed(app, ui);
    card(ui, |ui| {
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), egui::Sense::hover());
            let found = s.game.is_some();
            ui.painter().rect_filled(r, 16, if found { t.accent.gamma_multiply(0.25) } else { t.raised });
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, sign::GAME, egui::FontId::new(30.0, crate::theme::icons()), if found { t.link } else { t.ink3 });
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 3.0;
                match (&s.game, &s.problem) {
                    (Some(g), _) => {
                        ui.label(strong(&g.name, 21.0));
                        ui.label(body(now_text(g)));
                        if link(ui, if s.chosen { "Find the game automatically" } else { "Not your game?" }).clicked() {
                            if s.chosen {
                                app.engine.ask(Ask::Choose(None));
                            } else {
                                app.home.picking = !app.home.picking;
                            }
                        }
                    }
                    (None, Some(e)) if app.admin => {
                        ui.label(strong("Frames cannot be measured right now", 21.0));
                        ui.label(body(format!("Windows says: {e}. Frame Doctor keeps trying.")));
                    }
                    (None, _) => {
                        ui.label(strong("No game is running yet", 21.0));
                        ui.label(body("Start your game now or later. Frame Doctor notices it by itself."));
                        if !s.programs.is_empty() && link(ui, "It is already running").clicked() {
                            app.home.picking = !app.home.picking;
                        }
                    }
                }
            });
        });
        if app.home.picking {
            pick(app, ui, s);
        }
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(app.admin && s.problem.is_none(), |ui| {
                if button_sized(ui, Kind::Primary, sign::PLAY, "Start", 48.0, 18.0).clicked() {
                    app.engine.ask(Ask::Start);
                    app.home.picking = false;
                }
            });
            ui.add_space(12.0);
            ui.label(body("and record for"));
            parts::choice(ui, &mut app.set.length, &LENGTHS);
        });
    });

    ui.add_space(12.0);
    let start = app.set.start_key.filter(|_| app.keys_ok.first() == Some(&true)).map(|k| k.label());
    let mark = app.set.mark_key.filter(|_| app.keys_ok.get(1) == Some(&true)).map(|k| k.label());
    columns(ui, 3, 12.0, |ui, i| {
        let (n, head, text) = match i {
            0 => ("1", "Press Start", match &start {
                Some(k) => format!("Then switch to your game. The recording begins with a sound once the game is in front. In the game, {k} starts and stops it too."),
                None => "Then switch to your game. The recording begins with a sound once the game is in front.".into(),
            }),
            1 => ("2", "Play where it lags", match &mark {
                Some(k) => format!("Do what usually makes the game stutter. Press {k} the moment you feel a lag, and the report looks at it first."),
                None => "Do what usually makes the game stutter.".into(),
            }),
            _ => ("3", "Read the report", "A second sound tells you when it is done. Come back here to see what held the game back, and what you can do about it.".into()),
        };
        card(ui, |ui| {
            ui.set_min_height(118.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 12.0, t.raised);
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, n, egui::FontId::new(13.0, crate::theme::semi()), t.ink);
                ui.label(strong(head, 15.0));
            });
            ui.label(body(text));
        });
    });
    ui.add_space(10.0);
    ui.horizontal_top(|ui| {
        parts::lead(ui, sign::SHIELD, 15.0, t.good_text);
        ui.label(small("Made with anti-cheats in mind: Frame Doctor only reads what Windows measures anyway. It never touches the game, its files or its memory."));
    });

    if let Some(i) = app.lib.items.first().cloned() {
        section(ui, "Latest recording");
        if crate::pages::history::row(ui, &i, None).clicked() {
            app.show_item(&i);
        }
    }
}

fn now_text(g: &Game) -> String {
    if g.fps < 1.0 { "Running, but it draws nothing at the moment".into() } else { format!("Running at {:.0} FPS right now", g.fps) }
}

fn pick(app: &mut App, ui: &mut Ui, s: &State) {
    let t = t();
    ui.add_space(10.0);
    parts::card_with(ui, 12, t.raised, |ui| {
        ui.label(txt("Programs that draw pictures right now. Which one is the game?", 13.5, t.ink2));
        ui.add_space(4.0);
        if s.programs.is_empty() {
            ui.label(small("None at the moment. Switch to your game for a second, then come back."));
        }
        for g in s.programs.iter().take(8) {
            parts::ends(
                ui,
                32.0,
                |ui| {
                    ui.label(strong(&g.name, 14.0));
                    ui.label(small(format!("{}, {:.0} FPS", g.exe, g.fps)));
                },
                |ui| {
                    if button_sized(ui, Kind::Normal, "", "This one", 28.0, 13.0).clicked() {
                        app.engine.ask(Ask::Choose(Some(g.pid)));
                        app.home.picking = false;
                    }
                },
            );
        }
    });
}

fn armed(app: &mut App, ui: &mut Ui, s: &State) {
    let t = t();
    card(ui, |ui| {
        middle(ui, 330.0, |ui| {
            ui.add_space(56.0);
            ui.label(icon(sign::GAME, 46.0, t.link));
            ui.add_space(10.0);
            if s.phase == Phase::Starting {
                ui.label(strong("Starting", 24.0));
                ui.add(egui::Spinner::new().size(26.0).color(t.link));
                return;
            }
            match &s.game {
                Some(g) => {
                    ui.label(strong(format!("Now switch to {}", g.name), 24.0));
                    ui.label(body("The recording begins with a sound as soon as the game is in front."));
                }
                None => {
                    ui.label(strong("Now start your game", 24.0));
                    ui.label(body("The recording begins with a sound as soon as the game is in front. You can take your time."));
                }
            }
            if let Some(k) = app.set.start_key.filter(|_| app.keys_ok.first() == Some(&true)) {
                ui.label(small(format!("If nothing happens, press {} in the game.", k.label())));
            }
            ui.add_space(18.0);
            if button(ui, Kind::Normal, sign::CLOSE, "Cancel").clicked() {
                app.engine.ask(Ask::Cancel);
            }
        });
    });
}

fn recording(app: &mut App, ui: &mut Ui, s: &State) {
    let t = t();
    let n = &s.now;
    let name = s.game.as_ref().map_or("the game", |g| &g.name);
    card(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 6.0, t.bad);
            ui.label(txt(format!("Recording {name}"), 15.0, t.ink2));
        });
        parts::ends(
            ui,
            62.0,
            |ui| {
                ui.label(strong(clock(n.seconds), 46.0));
                if n.length > 0.0 {
                    ui.label(txt(format!("of {}", clock(n.length)), 18.0, t.ink3));
                }
            },
            |ui| {
                if button_sized(ui, Kind::Primary, sign::STOP, "Stop and show the report", 44.0, 15.0).clicked() {
                    app.engine.ask(Ask::Stop);
                }
                if button_sized(ui, Kind::Quiet, "", "Throw away", 44.0, 14.0).clicked() {
                    app.engine.ask(Ask::Cancel);
                }
            },
        );
        if n.length > 0.0 {
            ui.add_space(4.0);
            parts::meter(ui, (n.seconds / n.length) as f32, t.series[0], 6.0);
        }
    });
    ui.add_space(12.0);
    let fps = {
        let last: Vec<f32> = n.recent.iter().rev().take_while(|p| p.0 > n.seconds - 1.5).map(|p| p.1).collect();
        if last.is_empty() { 0.0 } else { 1000.0 / (last.iter().sum::<f32>() / last.len() as f32) }
    };
    let gpu = n.second.as_ref().and_then(|s| s.gpus.iter().map(|g| g.load).max_by(|a, b| a.total_cmp(b)));
    parts::tiles(ui, 4, |ui, i| match i {
        0 => parts::tile(ui, "Right now", &if fps > 0.0 { format!("{fps:.0}") } else { "–".into() }, "FPS", "over the last second", ""),
        1 => parts::tile(ui, "Slow frames so far", &n.slow.to_string(), "", &format!("out of {}", n.frames), ""),
        2 => parts::tile(ui, "Graphics card", &gpu.map_or("–".into(), |g| format!("{g:.0}")), "%", "busy", ""),
        _ => parts::tile(ui, "Moments you marked", &n.marks.to_string(), "", &app.set.mark_key.map_or(String::new(), |k| format!("with {}", k.label())), ""),
    });
    ui.add_space(12.0);
    card(ui, |ui| {
        let worst = n.recent.iter().map(|p| p.1).fold(0.0, f32::max);
        parts::ends(
            ui,
            22.0,
            |ui| {
                ui.label(txt("Frame times, last seconds", 13.5, t.ink2));
            },
            |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(small(format!("longest {}", ms(worst))));
                });
            },
        );
        chart::live(ui, &n.recent, 150.0);
    });
    ui.add_space(8.0);
    ui.label(small("You can leave this window alone and play. A sound tells you when the time is over."));
}
