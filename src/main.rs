//! notepad-rs: a native text editor for Windows.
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
mod term;
mod text;
mod ui;

use std::path::PathBuf;

use platform::{instance, notepad, window};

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
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    // Elevated for one registry write (Replace Windows Notepad): no window.
    if let Some(code) = notepad::run_helper(&args) {
        std::process::exit(code);
    }
    let files = cli_targets(args);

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
    let bg = settings.theme.canvas_hex();
    let hwnd = window::create(&class, bg, placement);
    prof("window created");

    let app = app::App::new(hwnd, window::dpi_of(hwnd), &files);
    window::install(Box::new(app), hwnd);
    window::send_initial_size(hwnd);
    window::show(hwnd);
    prof("window shown");
    window::run_loop();
}

/// Files to open from the command line: `path` or `path:line[:col]`, made
/// absolute. When Windows redirects `notepad.exe` here (Image File
/// Execution Options), the original exe comes first and Notepad's own
/// switches (/A, /W, /P...) follow: both are dropped, and an unquoted path
/// with spaces is taken whole, as Notepad does.
fn cli_targets(mut args: Vec<String>) -> Vec<PathBuf> {
    use text::indent::split_target;
    let exists = |a: &str| split_target(a).0.is_file();
    let redirected = args
        .first()
        .and_then(|a| std::path::Path::new(a.trim_matches('"')).file_name().map(|n| n.eq_ignore_ascii_case("notepad.exe")))
        .unwrap_or(false);
    if redirected {
        args.remove(0);
        args.retain(|a| !a.starts_with('/'));
        if args.len() > 1 && !args.iter().all(|a| exists(a)) {
            let joined = args.join(" ");
            if exists(&joined) {
                args = vec![joined];
            }
        }
    }
    args.iter()
        .filter_map(|a| {
            let (path, line, col) = split_target(a.trim_matches('"'));
            if !path.is_file() {
                return None;
            }
            let abs = std::path::absolute(&path).unwrap_or(path);
            Some(match line {
                Some(l) => PathBuf::from(format!("{}:{}:{}", abs.display(), l, col.unwrap_or(1))),
                None => abs,
            })
        })
        .collect()
}
