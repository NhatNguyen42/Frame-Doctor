//! Game prep: makes room for a game, and puts everything back afterwards.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Ui, vec2};
use fd_core::prep::{Choice, Running};
use fd_core::programs::nice_name;
use fd_win::prep as win;

use crate::app::App;
use crate::jobs::{Jobs, Plan, Step, gb};
use crate::parts::{self, Kind, body, button, button_sized, card, icon, page, section, sign, small, strong, txt};
use crate::store::Settings;
use crate::theme::t;

#[derive(Default)]
pub struct Prep {
    pub list: Vec<Running>,
    /// What to do with each program, by its lower-case file name.
    pub wish: HashMap<String, Choice>,
    pub busy: bool,
    pub steps: Vec<Step>,
    looking: bool,
    looked: Option<Instant>,
    /// Show programs that hardly use anything too.
    all: bool,
    /// The player is asked whether this one may be ended by force.
    sure: Option<Running>,
    memory: Option<(Instant, f32, f32)>,
}

fn key(r: &Running) -> String {
    r.exe.to_ascii_lowercase()
}

impl Prep {
    pub fn refresh(&mut self, jobs: &Jobs, skip: Vec<u32>) {
        if !self.looking {
            self.looking = true;
            jobs.programs(skip);
        }
    }

    pub fn found(&mut self, list: Vec<Running>, set: &Settings) {
        let w = win::windows_dir();
        for r in &list {
            let k = key(r);
            let remembered = set.choices.get(&k).copied();
            self.wish.entry(k).or_insert_with(|| remembered.unwrap_or_else(|| r.advice(&w)));
        }
        self.list = list;
        self.looking = false;
        self.looked = Some(Instant::now());
    }

    pub fn step(&mut self, s: Step) {
        // Ended after all: the line that asked for it is out of date.
        if let Some(name) = s.ok.then(|| s.text.strip_suffix(" was ended")).flatten() {
            self.steps.retain(|x| x.stubborn.as_ref().is_none_or(|r| r.name() != name));
        }
        self.steps.push(s);
    }

    fn choice(&self, r: &Running) -> Choice {
        self.wish.get(&key(r)).copied().unwrap_or_default()
    }

    /// Free and total RAM, at most a second old.
    fn memory(&mut self) -> (f32, f32) {
        match self.memory {
            Some((at, a, b)) if at.elapsed() < Duration::from_secs(1) => (a, b),
            _ => {
                let (a, b) = win::memory_mb();
                self.memory = Some((Instant::now(), a, b));
                (a, b)
            }
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let skip = app.skip();
    if app.prep.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) && !app.prep.busy {
        app.prep.refresh(&app.jobs, skip.clone());
    }
    let changes = app.jobs.changes();
    page(ui, "prep", |ui| {
        parts::title(ui, "Game prep", "Makes room for your game, and puts everything back afterwards.");
        if app.prep.busy || !app.prep.steps.is_empty() || !changes.is_empty() {
            active(app, ui, &changes);
            ui.add_space(12.0);
        }
        ready(app, ui, &skip, changes.is_empty());
        programs(app, ui, &skip);
        options(app, ui);
    });
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    sure(app, ui);
}

/// What was done, and the way back.
fn active(app: &mut App, ui: &mut Ui, changes: &fd_core::prep::Changes) {
    let t = t();
    card(ui, |ui| {
        ui.horizontal(|ui| {
            if app.prep.busy {
                ui.add(egui::Spinner::new().size(24.0).color(t.link));
            } else {
                ui.label(icon(sign::DONE, 26.0, t.good));
            }
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(strong(if app.prep.busy { "Working on it" } else if changes.is_empty() { "Done" } else { "Your PC is ready for the game" }, 19.0));
                if !changes.is_empty() {
                    let (day, time) = fd_win::util::local_time(changes.since);
                    ui.label(body(format!("{}, since {day}, {time}.", changes.summary())));
                }
            });
        });
        let mut end = None;
        if !app.prep.steps.is_empty() {
            ui.add_space(6.0);
            for s in &app.prep.steps {
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    ui.label(icon(if s.ok { sign::CHECK } else { sign::WARNING }, 14.0, if s.ok { t.good_text } else { t.warn }));
                    ui.label(txt(&s.text, 14.0, t.ink2));
                    if let Some(r) = &s.stubborn
                        && button_sized(ui, Kind::Danger, "", "End it now", 26.0, 13.0).clicked()
                    {
                        end = Some(r.clone());
                    }
                });
            }
        }
        if end.is_some() {
            app.prep.sure = end;
        }
        if app.prep.busy {
            return;
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if changes.is_empty() {
                if button(ui, Kind::Normal, "", "OK").clicked() {
                    app.prep.steps.clear();
                }
                return;
            }
            if button(ui, Kind::Primary, sign::UNDO, "Put everything back").clicked() {
                app.prep.busy = true;
                app.prep.steps.clear();
                app.jobs.undo(true);
            }
            if !changes.closed.is_empty() {
                let mut names: Vec<String> = changes.closed.iter().map(|c| nice_name(&c.exe)).collect();
                names.dedup();
                if button(ui, Kind::Quiet, "", "Put back, but keep the programs closed").on_hover_text(format!("These stay closed: {}", names.join(", "))).clicked() {
                    app.prep.busy = true;
                    app.prep.steps.clear();
                    app.jobs.undo(false);
                }
            }
        });
        if app.set.auto_undo && !changes.is_empty() {
            ui.label(small("This also happens by itself once you close the game."));
        }
    });
}

/// The big button, with what it is going to do.
fn ready(app: &mut App, ui: &mut Ui, skip: &[u32], first: bool) {
    let t = t();
    let (free, total) = app.prep.memory();
    card(ui, |ui| {
        let w = ui.available_width();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(w * 0.56);
                let close: Vec<&Running> = app.prep.list.iter().filter(|r| app.prep.choice(r) == Choice::Close).collect();
                let slow = app.prep.list.iter().filter(|r| app.prep.choice(r) == Choice::Slow).count();
                let mut v = Vec::new();
                let s = |n: usize| if n == 1 { "" } else { "s" };
                if !close.is_empty() {
                    v.push(format!("close {} program{} ({} of RAM)", close.len(), s(close.len()), gb(close.iter().map(|r| r.ram_mb).sum())));
                }
                if slow > 0 {
                    v.push(format!("slow down {slow} program{}", s(slow)));
                }
                if app.set.fast_plan {
                    v.push("set the power plan to full speed".into());
                }
                if app.set.pause_services {
                    v.push("pause Windows' background work".into());
                }
                if app.set.free_memory {
                    v.push("free up RAM".into());
                }
                ui.label(strong(if first { "Get ready for a game" } else { "Do it again" }, 19.0));
                let text = match v.len() {
                    0 => "Nothing is chosen below.".to_string(),
                    1 => format!("This will {}.", v[0]),
                    n => format!("This will {} and {}.", v[..n - 1].join(", "), v[n - 1]),
                };
                ui.label(body(text));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!app.prep.busy && !v.is_empty() && app.prep.looked.is_some(), |ui| {
                        if button_sized(ui, Kind::Primary, sign::BOLT, "Get ready", 42.0, 16.0).clicked() {
                            let programs = app.prep.list.iter().map(|r| (r.clone(), app.prep.choice(r))).filter(|x| x.1 != Choice::Keep).collect();
                            app.prep.busy = true;
                            app.prep.steps.clear();
                            app.jobs.prepare(Plan {
                                programs,
                                fast_plan: app.set.fast_plan,
                                services: app.set.pause_services,
                                memory: app.set.free_memory,
                                cache: app.set.empty_cache,
                                skip: skip.to_vec(),
                            });
                        }
                    });
                    if app.prep.looked.is_none() {
                        ui.add_space(4.0);
                        ui.label(small("Looking at your programs"));
                    }
                });
            });
            ui.add_space(w * 0.05);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.label(txt("RAM in use", 13.0, t.ink2));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(strong(format!("{:.1}", (total - free) / 1024.0), 24.0));
                    ui.label(txt(format!("of {:.0} GB", total / 1024.0), 14.0, t.ink2));
                });
                parts::meter(ui, (total - free) / total.max(1.0), if free < total * 0.1 { t.serious } else { t.series[0] }, 10.0);
                ui.add_space(4.0);
                if button_sized(ui, Kind::Normal, sign::MEMORY, "Free up RAM now", 30.0, 13.0)
                    .on_hover_text("Programs in the background hand back the RAM they are not using right now. They keep running.")
                    .clicked()
                {
                    app.jobs.free_memory(skip.to_vec(), app.set.empty_cache);
                }
            });
        });
    });
}

fn programs(app: &mut App, ui: &mut Ui, skip: &[u32]) {
    let t = t();
    section(ui, "Programs in the background");
    card(ui, |ui| {
        parts::ends(
            ui,
            30.0,
            |ui| {
                ui.label(body("Frame Doctor remembers what you choose. Programs are asked to close, so they can still save your work."));
            },
            |ui| {
                if app.prep.looking {
                    ui.add(egui::Spinner::new().size(18.0).color(t.link));
                } else if button_sized(ui, Kind::Quiet, sign::REFRESH, "", 28.0, 13.0).on_hover_text("Look again").clicked() {
                    app.prep.refresh(&app.jobs, skip.to_vec());
                }
            },
        );
        let list = app.prep.list.clone();
        let (big, little): (Vec<_>, Vec<_>) = list.into_iter().partition(|r| r.matters() || app.prep.choice(r) != Choice::Keep);
        if big.is_empty() && !app.prep.looking {
            ui.label(body("Nothing in the background uses much right now."));
        }
        for r in &big {
            line(app, ui, r);
        }
        if !little.is_empty() {
            parts::fold(ui, &mut app.prep.all, &format!("{} more that hardly use anything", little.len()), "");
            if app.prep.all {
                for r in &little {
                    line(app, ui, r);
                }
            }
        }
    });
}

fn line(app: &mut App, ui: &mut Ui, r: &Running) {
    let k = key(r);
    let mut c = app.prep.choice(r);
    let advice = r.advice(&win::windows_dir());
    ui.separator();
    parts::ends(
        ui,
        42.0,
        |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add_space(2.0);
                let n = ui.add(egui::Label::new(strong(r.name(), 14.5)).truncate());
                if !r.path.is_empty() {
                    n.on_hover_text(&r.path);
                }
                ui.label(small(r.uses()));
            });
        },
        |ui| {
            ui.scope_builder(egui::UiBuilder::new().id_salt(&k).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                if parts::choice(ui, &mut c, &[(Choice::Keep, "Keep"), (Choice::Slow, "Slow down"), (Choice::Close, "Close")]) {
                    app.prep.wish.insert(k.clone(), c);
                    // Only what differs from the advice has to be remembered.
                    if c == advice {
                        app.set.choices.remove(&k);
                    } else {
                        app.set.choices.insert(k.clone(), c);
                    }
                }
            });
        },
    );
}

fn options(app: &mut App, ui: &mut Ui) {
    section(ui, "What else to do");
    card(ui, |ui| {
        let s = &mut app.set;
        parts::switch(ui, &mut s.fast_plan, "Power plan at full speed", "The processor speeds up without hesitation while you play. It uses a little more power.");
        parts::switch(ui, &mut s.pause_services, "Pause Windows' background work", "Search indexing, app preloading, downloads and updates wait until you are done.");
        parts::switch(ui, &mut s.free_memory, "Free up RAM", "Programs in the background hand back RAM they are not using. This helps when your RAM is nearly full, otherwise it makes no difference.");
        if s.free_memory {
            ui.horizontal(|ui| {
                ui.add_space(44.0);
                ui.vertical(|ui| {
                    parts::switch(ui, &mut s.empty_cache, "Also empty Windows' file cache", "Shows more free RAM, but games may load slower for a while because Windows has to read files again. Best left off.");
                });
            });
        }
        parts::switch(ui, &mut s.auto_undo, "Put everything back when the game closes", "Reopens the closed programs and restores the power plan and background work.");
    });
}

/// Ending a program by force can lose work, so it is asked every time.
fn sure(app: &mut App, ui: &mut Ui) {
    let Some(r) = app.prep.sure.clone() else { return };
    let m = egui::Modal::new(egui::Id::unique("sure")).show(ui.ctx(), |ui| {
        ui.set_width(400.0);
        ui.label(strong(format!("End {} now?", r.name()), 19.0));
        ui.add_space(4.0);
        ui.label(body("Anything you have not saved in it will be lost."));
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if button(ui, Kind::Danger, "", "End it").clicked() {
                app.jobs.end_now(r.clone());
                app.prep.sure = None;
            }
            if button(ui, Kind::Normal, "", "Leave it open").clicked() {
                app.prep.sure = None;
            }
        });
    });
    if m.should_close() {
        app.prep.sure = None;
    }
    let _ = vec2(0.0, 0.0);
}
