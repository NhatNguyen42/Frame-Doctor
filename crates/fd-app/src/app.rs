//! The window as a whole: which page is open, and what happens when work is finished.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{CentralPanel, Frame, Margin, Panel, Stroke, Ui, vec2};
use fd_core::prep::Choice;
use fd_core::report::{Action, Setting};
use fd_win::desk::{self, Shortcuts};

use crate::engine::{Ask, Engine, News, Phase};
use crate::jobs::{Done, Jobs, memory_text};
use crate::pages::{checkup, history, home, prep, report, settings};
use crate::parts::{self, Kind, button, card_with, icon, nav, sign, small, strong, txt};
use crate::store::{Item, Library, Look, Settings};
use crate::theme::{self, t};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Home,
    Report,
    Checkup,
    Prep,
    History,
    Settings,
}

pub struct App {
    pub folder: PathBuf,
    pub set: Settings,
    saved: Settings,
    pub lib: Library,
    pub engine: Engine,
    pub jobs: Jobs,
    news: Receiver<News>,
    pub keys: Option<Shortcuts>,
    /// Which shortcuts Windows gave to this app.
    pub keys_ok: Vec<bool>,
    pub admin: bool,
    pub page: Page,
    /// Where the way back from a report leads.
    pub from: Page,
    pub open: Option<report::Open>,
    pub home: home::Home,
    pub checkup: checkup::Checkup,
    pub prep: prep::Prep,
    pub history: history::History,
    pub settings: settings::Page,
    notes: Vec<(Instant, String, bool)>,
    /// The player wants to close the app while things are still changed for a game.
    pub leaving: bool,
    leave: bool,
    /// Asked to close while a report was being put together: closes once that is saved.
    after_saving: bool,
    /// Off in test modes, which close without asking.
    pub asks_first: bool,
    unread: bool,
}

impl App {
    pub fn new(ctx: &egui::Context, admin: bool) -> App {
        let folder = desk::data_folder();
        let (tx, news) = channel();
        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let engine = Engine::start(tx.clone(), wake.clone());
        let keys = {
            let (tx, wake) = (tx.clone(), wake.clone());
            Shortcuts::new(move |i| {
                let _ = tx.send(News::Pressed(i));
                wake();
            })
        };
        let jobs = Jobs::new(tx, wake, &folder);
        let mut app = App::with(ctx, folder, engine, jobs, news, admin);
        app.keys = keys;
        app.register();
        let jobs = app.jobs.clone();
        desk::before_shutdown(move || {
            crate::engine::abandon();
            jobs.at_shutdown();
        });
        app
    }

    pub fn with(ctx: &egui::Context, folder: PathBuf, engine: Engine, jobs: Jobs, news: Receiver<News>, admin: bool) -> App {
        let set = Settings::load(&folder);
        theme::load_fonts(ctx);
        let app = App {
            lib: Library::open(folder.join("recordings")),
            saved: set.clone(),
            set,
            folder,
            engine,
            jobs,
            news,
            keys: None,
            keys_ok: vec![true, true],
            admin,
            page: Page::Home,
            from: Page::Home,
            open: None,
            home: Default::default(),
            checkup: Default::default(),
            prep: Default::default(),
            history: Default::default(),
            settings: Default::default(),
            notes: Vec::new(),
            leaving: false,
            leave: false,
            after_saving: false,
            asks_first: true,
            unread: false,
        };
        app.look(ctx);
        app.tell_engine();
        app
    }

    fn look(&self, ctx: &egui::Context) {
        let light = match self.set.look {
            Look::Dark => false,
            Look::Light => true,
            Look::Windows => ctx.system_theme() == Some(egui::Theme::Light),
        };
        theme::apply(ctx, light);
        let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
        fd_win::windows::colour_frame(!light, rgb(theme::t().rail), rgb(theme::t().ink2));
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if light { egui::SystemTheme::Light } else { egui::SystemTheme::Dark }));
    }

    fn tell_engine(&self) {
        self.engine.ask(Ask::Options { length: self.set.length, sounds: self.set.sounds, ping: self.set.ping });
    }

    pub fn register(&mut self) {
        if let Some(k) = &self.keys {
            self.keys_ok = k.set(&[self.set.start_key, self.set.mark_key]);
        }
    }

    pub fn note(&mut self, text: impl Into<String>, ok: bool) {
        self.notes.push((Instant::now(), text.into(), ok));
        if self.notes.len() > 5 {
            self.notes.remove(0);
        }
    }

    pub fn phase(&self) -> Phase {
        self.engine.state.lock().unwrap().phase
    }

    /// Processes that must be left alone: the game.
    pub fn skip(&self) -> Vec<u32> {
        self.engine.state.lock().unwrap().game.iter().map(|g| g.pid).collect()
    }

    pub fn show_item(&mut self, i: &Item) {
        match self.lib.load(i) {
            Ok(rec) => {
                let rep = fd_core::report::diagnose(&rec);
                self.open = Some(report::Open::new(i.clone(), rec, rep, self.lib.before(i).cloned()));
                self.from = if self.page == Page::Report { self.from } else { self.page };
                self.page = Page::Report;
            }
            Err(e) => self.note(format!("This recording cannot be read: {e}"), false),
        }
    }

    /// Takes in a recording from a file and shows it.
    pub fn open_file(&mut self, path: &std::path::Path) {
        let r = crate::store::read(path).and_then(|r| match r {
            r if r.format > fd_core::model::FORMAT => Err("it was made with a newer Frame Doctor".to_string()),
            r if !r.makes_sense() => Err(crate::store::DAMAGED.to_string()),
            r => Ok(r),
        });
        let i = r.and_then(|rec| match self.lib.same(&rec) {
            Some(i) => Ok(i.clone()),
            None => self.lib.add(&rec, &fd_core::report::diagnose(&rec)),
        });
        match i {
            Ok(i) => self.show_item(&i),
            Err(e) => self.note(format!("This recording cannot be opened: {e}"), false),
        }
    }

    /// Something a finding or a check offers to do.
    pub fn act(&mut self, a: &Action) {
        match a {
            Action::Close(list) => {
                for exe in list {
                    self.prep.wish.insert(exe.to_ascii_lowercase(), Choice::Close);
                }
                self.page = Page::Prep;
                self.prep.refresh(&self.jobs, self.skip());
            }
            Action::FreeMemory => self.jobs.free_memory(self.skip(), self.set.empty_cache),
            Action::Settings(page) => {
                if let Err(e) = desk::open(page) {
                    self.note(format!("Windows could not open that page: {e}"), false);
                }
            }
            Action::Set(s) => self.jobs.change(*s),
            Action::Checkup => {
                self.page = Page::Checkup;
            }
        }
    }

    fn heard(&mut self, ctx: &egui::Context, n: News) {
        match n {
            News::Report(b) => {
                let (rec, rep) = *b;
                match self.lib.add(&rec, &rep) {
                    Ok(i) => {
                        let before = self.lib.before(&i).cloned();
                        self.open = Some(report::Open::new(i, rec, rep, before));
                    }
                    Err(e) => {
                        let i = Item::of(&rec, &rep, String::new());
                        self.open = Some(report::Open::new(i, rec, rep, None));
                        self.note(format!("The recording could not be saved: {e}"), false);
                        self.after_saving = false;
                    }
                }
                self.from = Page::Home;
                self.page = Page::Report;
                self.unread = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            }
            News::Nothing(why) => self.note(why, false),
            News::Closed(name) => {
                if self.set.auto_undo && !self.prep.busy && !self.jobs.changes().is_empty() {
                    self.prep.busy = true;
                    self.prep.steps.clear();
                    self.jobs.undo(true);
                    self.note(format!("{name} was closed, so everything is put back"), true);
                }
            }
            News::Pressed(0) => self.engine.ask(Ask::Toggle),
            News::Pressed(_) => self.engine.ask(Ask::Mark),
            News::Job(d) => match d {
                Done::Checkup(b) => self.checkup.done(*b),
                Done::Programs(v) => self.prep.found(v, &self.set),
                Done::Step(s) => self.prep.step(s),
                Done::Ready => {
                    self.prep.busy = false;
                    self.prep.refresh(&self.jobs, self.skip());
                }
                Done::Undone(problems) => {
                    self.prep.busy = false;
                    // Stay open when something needs the player's eye.
                    let fine = problems.is_empty();
                    if fine {
                        self.note("Everything is back as it was", true);
                    }
                    problems.into_iter().for_each(|p| self.note(p, false));
                    self.prep.steps.clear();
                    self.prep.refresh(&self.jobs, self.skip());
                    self.leave |= self.leaving && fine;
                    self.leaving &= fine;
                }
                Done::Memory { before, after } => {
                    self.note(memory_text(before, after), true);
                    self.prep.refresh(&self.jobs, self.skip());
                }
                Done::Setting(Ok(b)) => {
                    // Only the first one is what the player had.
                    if !self.set.changed.iter().any(|c| c.setting == b.setting) {
                        self.set.changed.push(b);
                    }
                    self.note("Changed. You can take it back on the check-up page", true);
                    self.checkup.start(&self.jobs);
                }
                Done::Setting(Err(e)) => self.note(format!("That did not work: {e}"), false),
                Done::SettingBack(s, Ok(())) => {
                    self.set.changed.retain(|c| c.setting != s);
                    self.note("It is back to what it was", true);
                    self.checkup.start(&self.jobs);
                }
                Done::SettingBack(_, Err(e)) => self.note(format!("That did not work: {e}"), false),
                Done::File(p) => {
                    self.history.choosing = false;
                    if let Some(p) = p {
                        self.open_file(&p);
                    }
                }
            },
        }
    }

    pub fn change_back(&mut self, s: Setting) {
        if let Some(b) = self.set.changed.iter().find(|c| c.setting == s) {
            self.jobs.change_back(b.clone());
        }
    }

    fn rail(&mut self, ui: &mut Ui) {
        let t = t();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 9, t.accent);
            parts::logo(ui.painter(), r.center(), 23.0, egui::Color32::WHITE);
            ui.add_space(4.0);
            ui.label(strong(crate::NAME, 16.0));
        });
        ui.add_space(18.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        let phase = self.phase();
        let home_on = self.page == Page::Home || (self.page == Page::Report && self.from == Page::Home);
        let changed = !self.jobs.changes().is_empty();
        for (page, on, s, text, dot) in [
            (Page::Home, home_on, sign::PULSE, "Find the lag", phase == Phase::Recording),
            (Page::Checkup, self.page == Page::Checkup, sign::LIST, "PC check-up", false),
            (Page::Prep, self.page == Page::Prep, sign::BOLT, "Game prep", changed),
            (Page::History, self.page == Page::History || (self.page == Page::Report && self.from == Page::History), sign::HISTORY, "Recordings", false),
            (Page::Settings, self.page == Page::Settings, sign::SETTINGS, "Settings", false),
        ] {
            if nav(ui, on, s, text, dot).clicked() {
                self.page = page;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(4.0);
            ui.label(small(format!("Version {}", env!("CARGO_PKG_VERSION"))));
        });
    }

    fn admin_banner(&mut self, ui: &mut Ui) {
        let t = t();
        card_with(ui, 14, t.raised, |ui| {
            parts::ends(
                ui,
                36.0,
                |ui| {
                    ui.label(icon(sign::SHIELD, 20.0, t.warn));
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(txt("Measuring frames needs administrator rights", 14.0, t.ink));
                        ui.label(small("Windows shares its measurements only with administrators."));
                    });
                },
                |ui| {
                    if button(ui, Kind::Primary, "", "Restart with administrator rights").clicked() {
                        match desk::start_as_admin("--again") {
                            Ok(()) => self.leave = true,
                            Err(_) => self.note("Windows did not give the rights", false),
                        }
                    }
                },
            );
        });
        ui.add_space(12.0);
    }

    fn show_notes(&mut self, ctx: &egui::Context) {
        let t = t();
        const STAY: Duration = Duration::from_secs(7);
        self.notes.retain(|n| n.0.elapsed() < STAY);
        if self.notes.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::unique("notes")).anchor(egui::Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0)).order(egui::Order::Foreground).show(ctx, |ui| {
            for (_, text, ok) in &self.notes {
                Frame::new().fill(t.raised).stroke(Stroke::new(1.0, t.axis)).corner_radius(10).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                    ui.set_max_width(400.0);
                    ui.horizontal_top(|ui| {
                        parts::lead(ui, if *ok { sign::DONE } else { sign::WARNING }, 16.0, if *ok { t.good } else { t.warn });
                        ui.add(egui::Label::new(txt(text, 14.0, t.ink)).wrap());
                    });
                });
            }
        });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// Asks before leaving things changed.
    fn leaving(&mut self, ctx: &egui::Context) {
        let phase = self.phase();
        let recording = phase == Phase::Recording;
        if ctx.input(|i| i.viewport().close_requested()) && self.asks_first && !self.leave && (recording || phase == Phase::Working || !self.jobs.changes().is_empty()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.after_saving = phase == Phase::Working;
            self.leaving = !self.after_saving;
        }
        if self.after_saving && phase != Phase::Working {
            // The engine sends the recording before it changes its phase, so it is here by now.
            while let Ok(n) = self.news.try_recv() {
                self.heard(ctx, n);
            }
            if std::mem::take(&mut self.after_saving) {
                self.leave = self.jobs.changes().is_empty();
                self.leaving = !self.leave;
            }
        }
        if self.after_saving {
            parts::dialog(ctx, "leaving", "Saving the recording", "Frame Doctor closes as soon as that is done. You find it under Recordings the next time.", |ui| {
                ui.spinner();
            });
        }
        if self.leave {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.leaving {
            return;
        }
        let changes = self.jobs.changes();
        if changes.is_empty() && !self.prep.busy {
            // Only a recording is in the way. Once it is over there is nothing left to ask.
            if !recording {
                self.leaving = false;
                return;
            }
            let dismissed = parts::dialog(ctx, "leaving", "A recording is running", "If you close Frame Doctor now, there will be no report about it.", |ui| {
                ui.horizontal(|ui| {
                    if button(ui, Kind::Primary, "", "Keep recording").clicked() {
                        self.leaving = false;
                    }
                    if button(ui, Kind::Normal, "", "Close anyway").clicked() {
                        self.leave = true;
                    }
                });
            });
            self.leaving &= !dismissed;
            return;
        }
        let mut text = format!("Your PC is still set up for a game: {}.", changes.summary());
        if recording {
            text.push_str(" A recording is running too, and there will be no report about it if you close Frame Doctor now.");
        }
        let dismissed = parts::dialog(ctx, "leaving", "Put everything back first?", &text, |ui| {
            if self.prep.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(parts::body("Putting things back"));
                });
                return;
            }
            ui.horizontal(|ui| {
                if button(ui, Kind::Primary, sign::UNDO, "Put back and close").clicked() {
                    self.prep.busy = true;
                    self.jobs.undo(true);
                }
                if button(ui, Kind::Normal, "", "Leave it").on_hover_text("Frame Doctor offers to put it back the next time you open it").clicked() {
                    self.leave = true;
                }
                if button(ui, Kind::Quiet, "", "Cancel").clicked() {
                    self.leaving = false;
                }
            });
        });
        self.leaving &= !dismissed || self.prep.busy;
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        #[cfg(debug_assertions)]
        crate::crash_if_asked("--crash-window");
        while let Ok(n) = self.news.try_recv() {
            self.heard(ctx, n);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let t = t();
        let ctx = ui.ctx().clone();
        self.unread = false;
        let rail = Frame::new().fill(t.rail).inner_margin(Margin::symmetric(14, 14));
        Panel::left("rail").resizable(false).exact_size(206.0).frame(rail).show(ui, |ui| self.rail(ui));
        CentralPanel::no_frame().frame(Frame::new().fill(t.page)).show(ui, |ui| match self.page {
            Page::Home => home::show(self, ui),
            Page::Report => report::show(self, ui),
            Page::Checkup => checkup::show(self, ui),
            Page::Prep => prep::show(self, ui),
            Page::History => history::show(self, ui),
            Page::Settings => settings::show(self, ui),
        });
        self.show_notes(&ctx);
        self.leaving(&ctx);
        if self.set != self.saved {
            if self.set.look != self.saved.look {
                self.look(&ctx);
            }
            if (self.set.start_key, self.set.mark_key) != (self.saved.start_key, self.saved.mark_key) {
                self.register();
            }
            self.tell_engine();
            self.set.save(&self.folder);
            self.saved = self.set.clone();
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.engine.close();
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        t().page.to_normalized_gamma_f32()
    }
}

impl App {
    /// The banner on pages that need frames to be measured.
    pub fn rights(&mut self, ui: &mut Ui) {
        if !self.admin {
            self.admin_banner(ui);
        }
    }
}
