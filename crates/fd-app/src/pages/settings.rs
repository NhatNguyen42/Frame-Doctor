//! Settings of the app itself.

use egui::{Event, Key, Ui};
use fd_win::desk::{self, Combo};

use crate::app::App;
use crate::parts::{self, Kind, body, button_sized, card, page, section, sign, small, strong, txt};
use crate::store::Look;
use crate::theme::t;

#[derive(Default)]
pub struct Page {
    /// Waits for the keys of this shortcut.
    catching: Option<usize>,
    refused: bool,
}

/// The number Windows gives a key.
fn code(k: Key) -> Option<u16> {
    let n = k.name();
    if let Some(f) = n.strip_prefix('F').and_then(|x| x.parse::<u16>().ok()).filter(|f| (1..=24).contains(f)) {
        return Some(0x6F + f);
    }
    if n.len() == 1 && n.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(n.as_bytes()[0].to_ascii_uppercase() as u16);
    }
    Some(match k {
        Key::Space => 0x20,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::End => 0x23,
        Key::Home => 0x24,
        Key::ArrowLeft => 0x25,
        Key::ArrowUp => 0x26,
        Key::ArrowRight => 0x27,
        Key::ArrowDown => 0x28,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        _ => return None,
    })
}

pub fn show(app: &mut App, ui: &mut Ui) {
    page(ui, "settings", |ui| {
        let t = t();
        parts::title(ui, "Settings", "");
        card(ui, |ui| {
            ui.label(strong("Look", 15.0));
            ui.add_space(2.0);
            parts::choice(ui, &mut app.set.look, &[(Look::Dark, "Dark"), (Look::Light, "Light"), (Look::Windows, "Like Windows")]);
        });

        section(ui, "Shortcuts inside the game");
        card(ui, |ui| {
            ui.label(body("These work while your game is in front. Pick keys that the game does not use."));
            ui.add_space(6.0);
            shortcut(app, ui, 0, "Start and stop recording");
            shortcut(app, ui, 1, "\"I felt a lag just now\"");
            if app.settings.refused {
                ui.label(txt("Use an F key, or Ctrl or Alt together with another key.", 13.5, t.bad_text));
            }
        });

        section(ui, "Recording");
        card(ui, |ui| {
            parts::switch(ui, &mut app.set.sounds, "Sounds", "A short tone when a recording starts, stops, or when you mark a moment.");
            parts::switch(
                ui,
                &mut app.set.ping,
                "Test the connection while recording",
                "Sends a tiny test packet to your router and to the internet (1.1.1.1) twice a second, to tell network lag apart from slow frames. Nothing else ever leaves your PC.",
            );
            parts::switch(ui, &mut app.set.auto_undo, "Put everything back when the game closes", "Belongs to the game prep page.");
        });

        section(ui, "Files");
        card(ui, |ui| {
            let folder = app.folder.join("recordings");
            let n = app.lib.items.len();
            parts::ends(
                ui,
                34.0,
                |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(txt(format!("{n} recording{} on this PC", if n == 1 { "" } else { "s" }), 14.0, t.ink));
                        ui.label(small(folder.display().to_string()));
                    });
                },
                |ui| {
                    if button_sized(ui, Kind::Normal, sign::FOLDER, "Open the folder", 30.0, 13.0).clicked() {
                        let _ = std::fs::create_dir_all(&folder);
                        if let Err(e) = desk::open(&folder.display().to_string()) {
                            app.note(format!("The folder could not be opened: {e}"), false);
                        }
                    }
                },
            );
        });

        section(ui, "About");
        card(ui, |ui| {
            ui.label(txt(format!("{} {}", crate::NAME, env!("CARGO_PKG_VERSION")), 14.0, t.ink));
            ui.label(body("Reads the measurements Windows makes anyway, the way Intel's PresentMon does. It does not change games, does not look into their memory and draws nothing over them, so anti-cheats have nothing to object to."));
            ui.add_space(4.0);
            if parts::link(ui, "Licences of the free software inside").clicked() {
                let p = app.folder.join("licences.txt");
                let r = std::fs::create_dir_all(&app.folder).and_then(|_| std::fs::write(&p, crate::licences())).map_err(|e| e.to_string()).and_then(|_| desk::open(&p.display().to_string()));
                if let Err(e) = r {
                    app.note(format!("The text could not be opened: {e}"), false);
                }
            }
        });
    });
}

fn shortcut(app: &mut App, ui: &mut Ui, i: usize, text: &str) {
    let t = t();
    let now = if i == 0 { app.set.start_key } else { app.set.mark_key };
    let catching = app.settings.catching == Some(i);
    let taken = now.is_some() && app.keys.is_some() && app.keys_ok.get(i) == Some(&false);
    let mut new: Option<Option<Combo>> = None;
    parts::ends(
        ui,
        38.0,
        |ui| {
            ui.label(txt(text, 14.0, t.ink));
            if taken {
                ui.label(txt("Another program already uses these keys", 13.0, t.bad_text));
            }
        },
        |ui| {
            if catching {
                if button_sized(ui, Kind::Quiet, "", "Cancel", 30.0, 13.0).clicked() {
                    app.settings.catching = None;
                }
                ui.label(txt("Press the keys now", 14.0, t.link));
                return;
            }
            if now.is_some() && button_sized(ui, Kind::Quiet, sign::CLOSE, "", 30.0, 11.0).on_hover_text("No shortcut").clicked() {
                new = Some(None);
            }
            if button_sized(ui, Kind::Normal, "", &now.map_or("None".into(), |k| k.label()), 30.0, 13.0).on_hover_text("Click to change").clicked() {
                app.settings.catching = Some(i);
                app.settings.refused = false;
            }
        },
    );
    if catching {
        // While waiting, the old shortcuts would swallow the keys.
        if let Some(k) = &app.keys {
            k.set(&[None, None]);
        }
        let pressed = ui.input_mut(|x| {
            let e = x.events.iter().find_map(|e| match e {
                Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            });
            x.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_)));
            e
        });
        if let Some((key, m)) = pressed {
            app.settings.catching = None;
            if key != Key::Escape {
                let c = code(key).map(|key| Combo { ctrl: m.ctrl, alt: m.alt, shift: m.shift, key }).filter(|c| c.is_usable());
                app.settings.refused = c.is_none();
                if c.is_some() {
                    new = Some(c);
                }
            }
        }
        if app.settings.catching.is_none() && new.is_none() {
            app.register();
        }
    }
    if let Some(k) = new {
        if i == 0 {
            app.set.start_key = k;
        } else {
            app.set.mark_key = k;
        }
        // Registers them too, even if the same keys were pressed again.
        app.register();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_right_numbers() {
        assert_eq!(code(Key::F1), Some(0x70));
        assert_eq!(code(Key::F12), Some(0x7B));
        assert_eq!(code(Key::A), Some(0x41));
        assert_eq!(code(Key::Num7), Some(0x37));
        assert_eq!(code(Key::F), Some(0x46));
        assert_eq!(code(Key::Enter), None);
    }
}
