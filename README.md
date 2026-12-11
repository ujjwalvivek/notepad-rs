# notepad-rs

A mini Notepad++ that feels like a very lite Zed. Native Win32 +
Direct2D, one 22 MB exe, opens in ~100 ms, handles 100 MB logs.
Squared, dense, dark (or light) — the GPUI look without the GPUI weight.

See [docs/design.md](docs/design.md) for architecture and decisions.

## Run

```powershell
cargo run --release                 # build + launch
cargo run --release -- a.txt b.rs   # open files as tabs
cargo test --release                # text core, editor, keymap, session tests
```

Requirements: stable Rust (x86_64-pc-windows-msvc) + VS Build Tools for the
MSVC linker/compiler (tree-sitter grammars are C).

Deploy: copy `target\release\notepad-rs.exe` over
`%LOCALAPPDATA%\Programs\Notepad\notepad-rs.exe` (close the running one first).

## Keys

| | |
| --- | --- |
| Files | `Ctrl+N` new · `Ctrl+O` open · `Ctrl+S` save · `Ctrl+Shift+S` save as · `Ctrl+W` close · `Ctrl+Shift+T` reopen closed · `Ctrl+Tab` / `Ctrl+PgDn` next tab |
| Find | `Ctrl+F` find · `Ctrl+H` replace · `F3` / `Shift+F3` next/prev · `Alt+C/W/R` case/word/regex · `Ctrl+G` go to line (`line:col`) |
| Multi-cursor | `Ctrl+D` add next occurrence · `Ctrl+Shift+L` all occurrences · `Ctrl+Alt+↑/↓` add caret · `Ctrl+click` add caret · `Alt+drag` column select · `Esc` single caret |
| Lines | `Alt+↑/↓` move · `Ctrl+Shift+D` duplicate · `Ctrl+Shift+K` delete · `Ctrl+L` select · `Ctrl+/` comment · `Tab`/`Shift+Tab` indent |
| View | `Ctrl+Shift+P` command palette · `Alt+Z` wrap · `Ctrl+=` / `Ctrl+-` / `Ctrl+0` zoom (or `Ctrl+wheel`) · `Ctrl+Shift+[` / `]` fold/unfold · `Alt+0` fold all |
| Bookmarks | `Ctrl+F2` toggle (or click the gutter's left edge) · `F2` / `Shift+F2` next/prev |
| Settings | `Ctrl+,` opens `settings.ini` in a tab; saving applies it |

Status bar items are clickable: position (go to line), language, indentation,
encoding (save with / reopen with), line endings.

Tabs, carets and unsaved edits come back on the next start (Windows 11
Notepad model). Files keep their encoding and line endings byte-for-byte.
