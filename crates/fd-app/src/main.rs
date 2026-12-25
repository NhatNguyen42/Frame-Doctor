//! Frame Doctor: finds out why a game lags.
#![windows_subsystem = "windows"]
#![forbid(unsafe_code)]

mod app;
mod chart;
mod engine;
mod export;
mod jobs;
mod pages;
mod parts;
#[cfg(debug_assertions)]
mod shots;
mod store;
mod theme;

use fd_win::{desk, util};

pub const NAME: &str = "Frame Doctor";
/// Under this name a running copy can be found.
const ONE: &str = "FrameDoctorApp";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(debug_assertions)]
    if args.first().is_some_and(|a| a == "--shot") {
        return shots::take(&args[1..]);
    }
    #[cfg(debug_assertions)]
    if args.first().is_some_and(|a| a == "--export") {
        return shots::export(&args[1..]);
    }
    #[cfg(debug_assertions)]
    if args.first().is_some_and(|a| a == "--drive") {
        return shots::drive(&args[1..]);
    }
    let has = |what: &str| args.iter().any(|a| a == what);
    // `--again`: started by a copy without administrator rights that closes at this moment.
    let again = has("--again");
    if !again && desk::call_open_copy(ONE) {
        return;
    }
    // Windows only lets administrators measure frames. Ask once; without it the rest still works.
    let admin = util::is_elevated();
    if !admin && !has("--as-is") && desk::start_as_admin("").is_ok() {
        return;
    }
    if !desk::be_first(ONE, std::time::Duration::from_secs(if again { 8 } else { 0 })) {
        desk::call_open_copy(ONE);
        return;
    }
    desk::listen_for_calls(ONE);
    std::panic::set_hook(Box::new(crashed));
    #[cfg(debug_assertions)]
    if has("--crash") {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(3));
            crash_if_asked("--crash");
        });
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(NAME)
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([860.0, 560.0])
            .with_icon(icon()),
        centered: true,
        ..Default::default()
    };
    let r = eframe::run_native(NAME, options, Box::new(move |cc| Ok(Box::new(app::App::new(&cc.egui_ctx, admin)))));
    engine::finish();
    if let Err(e) = r {
        desk::tell(NAME, &format!("The window could not be opened. The graphics driver may be missing or out of date.\n\nWindows says: {e}"));
    }
}

/// For trying out what the player gets to see when something goes wrong.
#[cfg(debug_assertions)]
pub fn crash_if_asked(how: &str) {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    if std::env::args().any(|a| a == how) && (how == "--crash" || start.elapsed().as_secs() >= 3) {
        panic!("crashing on request");
    }
}

/// Says what happened instead of vanishing, and leaves nothing running behind.
fn crashed(what: &std::panic::PanicHookInfo) {
    // The thread that takes in the measurements notes its own trouble, and only the recording is lost.
    let small = std::thread::current().name() == Some("trace");
    if !small {
        engine::abandon();
    }
    let file = desk::data_folder().join("crash.txt");
    let _ = std::fs::create_dir_all(desk::data_folder());
    let _ = std::fs::write(&file, format!("{NAME} {}\n{what}\n", env!("CARGO_PKG_VERSION")));
    if small {
        return;
    }
    desk::tell(NAME, &format!("Something went wrong, and {NAME} has to close. The recordings you have saved are safe.\n\nWhat happened is written in\n{}", file.display()));
    std::process::exit(1);
}

/// Texts that the licences of the parts of this app ask for.
pub fn licences() -> String {
    include_str!("../assets/licences.txt").to_string()
}

fn icon() -> egui::IconData {
    let bytes = include_bytes!("../assets/icon.png");
    let read = || -> Option<egui::IconData> {
        let mut r = png::Decoder::new(std::io::Cursor::new(&bytes[..])).read_info().ok()?;
        let mut rgba = vec![0; r.output_buffer_size()?];
        let i = r.next_frame(&mut rgba).ok()?;
        rgba.truncate(i.buffer_size());
        Some(egui::IconData { rgba, width: i.width, height: i.height })
    };
    read().unwrap_or_default()
}
