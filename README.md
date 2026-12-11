# notepad-rs

A mini-Notepad++ for Windows in pure Rust + GPUI: compact, minimal, dark,
squared-off (Zed-style chrome), single executable, instant launch.

**Status: Phase 3.** Everything from Phases 1–2 (tabs, file I/O,
encoding/EOL preservation, session restore, crash-recovery drafts, atomic
saves), plus: clickable custom title bar (28px, plain square traffic lights
at the right edge, brand-icon app menu), settings panel (font zoom
`Ctrl+=/-/0`, Dark/Light theme, session toggle), goto-line (`Ctrl+G`),
folding (menu), bookmarks (`Ctrl+F2` toggle, `F2`/`Shift+F2` jump — blue
gutter bars), Alt+drag column selection (in the editor widget), ~18
highlighting grammars, and a GUI-subsystem exe (no console window).
Shortcuts: `Ctrl+N/O/S/Shift+S/W/Tab/Shift+Tab/G/Q/,`, `Alt+Z` wrap.
Next: Phase 4 — replacing the system Notepad (installer, default-app
registration, `notepad` command redirect) — see [DESIGN.md](DESIGN.md).

## Run

```powershell
cargo run            # debug build + launch
cargo run --release  # optimized build + launch
cargo run -- file1.txt file2.rs   # open files as tabs
cargo test           # encoding/EOL round-trip tests
```

Requirements: stable Rust (x86_64-pc-windows-msvc) + VS Build Tools / Windows
SDK for the MSVC linker. First build compiles ~800 crates (GPUI stack) and
takes a few minutes; incremental builds are seconds.

## Try it

Open a few files, click between tabs, edit (the tab dot turns into a blue
`●` when dirty), `Ctrl+S` to save — CRLF/UTF-16/ANSI files keep their
original encoding and line endings. `Alt+Z` toggles word wrap.

The window uses a custom squared-off title bar (no OS chrome): the brand icon
and tab strip live in a compact 28px title row, with custom square traffic-light
controls (minimize / maximize-restore / close) at the top-right. Drag the title
row to move the window; double-click it to maximize/restore. Tabs, cursor
positions, and unsaved drafts are restored on the next launch.
