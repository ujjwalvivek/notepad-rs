<p align="center">
  <img src="assets/brand/icon-128.png" width="96" alt="notepad-rs">
</p>

<h1 align="center">notepad-rs</h1>

<p align="center">
  A mini Notepad++ that feels like a very lite Zed.<br>
  The window is the document: no menu row, no tab strip, no status bar.
</p>

<p align="center">
  <b>~100 ms</b> to a painted window · <b>22 MB</b> single exe · opens <b>100 MB</b> logs · native Win32 + Direct2D
</p>

![The canvas: just your text](docs/screenshots/canvas.png)

## The idea

Most editors still wear the 1995 layout: menus, then tabs, then a status
bar, then window buttons. notepad-rs keeps only the text and puts
everything else one gesture away.

- **Canvas.** A quiet breadcrumb, a `Ctrl K` pill and squared, hand-drawn
  traffic lights. The footer is a dim `line:col · language` note that
  expands on hover.
- **Rail on demand.** Rest the pointer on the left edge and your open files
  slide in; `Ctrl+B` pins them. Drag to reorder, drag onto the page to
  split.
- **One command bar.** `Ctrl+K`: type a file name, `>` for commands, `:42`
  to jump to a line, `/text` to find.
- **Alt still works.** Tap `Alt` (or `F10`) for the classic File / Edit /
  Selection / View menus.

## Tour

| | |
| --- | --- |
| ![Open files rail with a split pair](docs/screenshots/rail-split.png) | ![Command bar](docs/screenshots/command-bar.png) |
| **Rail + split.** Hover the left edge for open files. Two split files show as one joined row; the focused half is marked. | **Command bar.** Most recently used files first; `Enter` flips back to the previous file. |
| ![Floating find panel](docs/screenshots/find.png) | ![Light theme](docs/screenshots/light.png) |
| **Find.** Incremental, case / whole word / regex, match ticks on the scrollbar, replace one or all. | **Light theme.** GPUI Default Light; one neutral grey ramp per theme. |

![Welcome page](docs/screenshots/welcome.png)

## What it does

- **Editing (lite Zed):** multi-cursor (`Ctrl+D`, `Ctrl+Alt+↑/↓`,
  `Ctrl+click`), `Alt+drag` column select, smart indent, comment toggle,
  move / duplicate / delete lines, bracket matching, Notepad++-style smart
  highlight of the selected word.
- **Notepad++ soul:** tree-sitter highlighting for 20+ languages (plus a tiny
  highlighter for SQL, INI, Batch, PowerShell and logs), folding, bookmarks,
  word wrap, whitespace view, zoom, split view.
- **Files done right:** UTF-8 (± BOM), UTF-16 LE/BE and Windows-1252 with
  CRLF / LF / CR preserved byte-for-byte; atomic saves; reloads files changed
  on disk.
- **Never lose text:** like Windows 11 Notepad, tabs and unsaved edits come
  back on the next start.
- **Big files:** only visible lines are laid out and highlighted; a 100 MB,
  850K-line log loads in about 0.2 s of work.

## Keys

| | |
| --- | --- |
| Anywhere | `Ctrl+K` / `Ctrl+P` go to file · `Ctrl+Shift+P` commands · `Ctrl+B` pin rail · `Alt` menu · `Ctrl+,` settings |
| Files | `Ctrl+N` new · `Ctrl+O` open · `Ctrl+S` save · `Ctrl+Shift+S` save as · `Ctrl+W` close · `Ctrl+Shift+T` reopen closed · `Ctrl+Tab` next |
| Find | `Ctrl+F` find · `Ctrl+H` replace · `F3` / `Shift+F3` next/prev · `Alt+C/W/R` case/word/regex · `Ctrl+G` go to line |
| Multi-cursor | `Ctrl+D` next occurrence · `Ctrl+Shift+L` all occurrences · `Ctrl+Alt+↑/↓` add caret · `Esc` single caret |
| Lines | `Alt+↑/↓` move · `Ctrl+Shift+D` duplicate · `Ctrl+Shift+K` delete · `Ctrl+L` select · `Ctrl+/` comment |
| Split | `Ctrl+\` split / unsplit · `F6` other pane · drag a file from the rail onto the page |
| View | `Alt+Z` wrap · `Ctrl+=` / `Ctrl+-` / `Ctrl+0` zoom · `Ctrl+Shift+[` / `]` fold · `Alt+0` fold all · `Ctrl+F2` / `F2` bookmarks |

Settings live in `settings.ini` (`Ctrl+,` opens it in a tab; saving applies
it): font size, theme, wrap, whitespace, session restore, rail.

## Build

```powershell
cargo run --release                 # build + launch
cargo run --release -- a.txt b.rs   # open files
cargo test --release                # text core, editor, keymap, session tests
```

Requires stable Rust (x86_64-pc-windows-msvc) and VS Build Tools (the
tree-sitter grammars are C). Deploy by copying `target\release\notepad-rs.exe`
to `%LOCALAPPDATA%\Programs\Notepad\` (close the running one first).

Architecture and the decisions behind it: [docs/design.md](docs/design.md).
