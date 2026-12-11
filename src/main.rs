//! notepad-rs: a mini Notepad++ that feels like a very lite Zed.
//!
//! Layers (bottom up):
//! - `text`     rope buffer + undo, encodings, tree-sitter syntax, search
//! - `editor`   multi-cursor editor model + its view (layout, paint, input)
//! - `gfx`      Direct2D / DirectWrite renderer (our tiny "GPUI")
//! - `ui`       theme tokens + widgets
//! - `platform` Win32 window, input, clipboard, dialogs, single instance
//! - `app`      tabs, chrome, overlays, commands, session
//!
//! See docs/design.md.

#![cfg_attr(not(test), windows_subsystem = "windows")]
// A misspelled/unimported Win32 constant in a `match` silently becomes a
// catch-all binding; make that a hard error.
#![deny(unreachable_patterns)]

mod app;
mod editor;
mod gfx;
mod platform;
mod text;
mod ui;

use std::path::PathBuf;

use platform::{instance, window};

/// Startup profiling: `NOTEPAD_PROFILE=1` prints "[  12ms] label @epoch"
/// lines to stderr.
pub fn prof(label: &str) {
    static START: std::sync::OnceLock<(bool, std::time::Instant)> = std::sync::OnceLock::new();
    let (enabled, start) = START.get_or_init(|| (std::env::var_os("NOTEPAD_PROFILE").is_some(), std::time::Instant::now()));
    if *enabled {
        let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        eprintln!("[{:>5}ms] {label} @{epoch}", start.elapsed().as_millis());
    }
}

fn main() {
    prof("main start");
    let files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .collect();

    // NOTEPAD_INSTANCE isolates test instances from the user's real one.
    let instance_id = std::env::var("NOTEPAD_INSTANCE").unwrap_or_default();
    let class = window::class_name(&instance_id);
    if let instance::Role::Secondary = instance::acquire(&instance_id) {
        if instance::forward(&class, &files) {
            return;
        }
    }
    prof("single instance");
    gfx::prewarm_fonts();

    let settings = app::session::Settings::load();
    let placement = app::session::Session::load().window.map(|w| {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT;
        WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: w[4] as u32,
            rcNormalPosition: RECT { left: w[0], top: w[1], right: w[2], bottom: w[3] },
            ..Default::default()
        }
    });
    let bg = if settings.dark { 0x0A0A0A } else { 0xFFFFFF };
    let hwnd = window::create(&class, bg, placement);
    prof("window created");

    let app = app::App::new(hwnd, window::dpi_of(hwnd), &files);
    window::install(Box::new(app), hwnd);
    window::send_initial_size(hwnd);
    window::show(hwnd);
    prof("window shown");
    window::run_loop();
}
