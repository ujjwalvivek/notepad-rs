# notepad-rs — Design

A native text editor for Windows: single exe,
instant start, squared/dense/dark UI, and an editor that stays fast on
100 MB logs. Windows only.

## Decisions

| Decision | Choice | Why |
| --- | --- | --- |
| UI stack | Our own: Win32 window + Direct2D/DirectWrite (`gfx`), immediate-mode painting with per-frame hit regions | GPUI cost 270–480 ms platform init + 200–300 ms gpui-kit init and a 62 MB exe. Same GPUI look, ~10× faster start |
| Renderer | Software Direct2D target (`NOTEPAD_GPU=1` opts into hardware) | Creating a hardware target loads the GPU driver: ~400 ms cold. Editor frames are 1–2 ms in software |
| Editor | Own: ropey rope, transactional undo, multi-cursor, only visible lines laid out | gpui-component's editor targeted ≤50K lines; ours opens a 100 MB / 850K-line log |
| Highlighting | tree-sitter (curated grammars, viewport-only queries) + a tiny line-based "lite" highlighter for SQL/INI/Batch/PowerShell/Log | The SQL grammar alone was 13 MB of tables |
| Look | Canvas: the window is the document. No menu row / tab strip / status bar; hand-drawn icons; squared traffic lights; one neutral grey ramp per theme (GPUI Default Dark/Light colors, Cascadia Mono 13/20) | "Menus, then tabs, then buttons" is the 1995 layout; everything else is one gesture away |
| Navigation | Rail on demand (left-edge dwell, Ctrl+B pins), Ctrl+K command bar (files / `>` / `:` / `/`), Alt shows the classic menus | Zero chrome while writing, still discoverable |
| Persistence | Windows 11 Notepad model: tabs + unsaved edits always come back | Drafts in `%LOCALAPPDATA%\notepad-rs\recovery`, session in `%APPDATA%\notepad-rs` |

## Layers

```text
src/
  main.rs          entry: single instance, window, app, message loop
  text/            platform-independent core
    buffer.rs      rope + selections + transactional undo/redo + edit log
    encoding.rs    UTF-8 (+BOM) / UTF-16 LE+BE / Windows-1252 + EOL, one-pass decode
    syntax.rs      language registry, incremental tree-sitter, viewport highlighting
    lite.rs        line-based highlighter for grammar-less languages
    search.rs      plain / case / whole word / regex find + replace
  editor/
    mod.rs         editing model: multi-cursor ops, folds, bookmarks, search state
    view.rs        line layout cache, paint, hit test, vertical movement, scrolling
  gfx/mod.rs       Direct2D/DirectWrite renderer (our tiny "GPUI"), DIP units
  gfx/sketch.rs    hand-drawn icons (wobbled Bézier strokes, seeded: no shimmer)
  term/            terminal core, no UI
    pty.rs         ConPTY: shell on a pseudoconsole; reader / writer / exit threads
    screen.rs      VT screen (vte parser): grid, scrollback, alt screen, SGR, OSC title / cwd
    mod.rs         session: feed, resize, paste, selection; key encoding; shell choice
  ui/              theme tokens, text input widget
  platform/        Win32: window + input + custom frame, clipboard, COM init, single instance
  app/
    mod.rs         App (platform Handler): tabs, input routing, commands
    commands.rs    one table → keymap, menus, command palette
    document.rs    file I/O, encoding/EOL, atomic save, external-change reload
    session.rs     settings.ini, session.txt, recovery drafts, GPUI-era migration
    input.rs       keyboard / mouse routing
    chrome.rs      header band, traffic lights, footer note, rail, Alt menu strip
    command_bar.rs Ctrl+K: files, > commands, : line, / find
    overlays.rs    menus, floating find panel, prompt
    welcome.rs     welcome / about page (the only branding)
    terminal.rs    terminal page: session chips, grid paint, input, selection
```

Rules that keep it fast and correct:

- **Viewport-only work.** Layouts, highlighting, smart highlight and bracket
  matching only touch visible lines. Lines over 4K chars are laid out in a
  window around the horizontal scroll.
- **One edit path.** Every change is `Buffer::transact` → one undo step →
  edit log → tree-sitter `Tree::edit`, fold/bookmark shifting.
- **No re-entrancy.** The app lives in a `RefCell`; anything that pumps
  messages (`DestroyWindow`) runs through `window::defer`.
- **Startup is parallel.** Fonts and the active tab's tree-sitter compile +
  parse run on background threads while the window and render target are
  created. The icon is raw BGRA (no WIC/COM).
- **Never block typing.** Recovery drafts write from an O(1) rope clone on a
  background thread (synchronously only on exit/shutdown).

## Performance (measured, Ryzen desktop, noisy)

| | GPUI version | Now |
| --- | --- | --- |
| Process start → window shown | 580–880 ms | 75–150 ms |
| Exe size | 62 MB | 20.4 MB |
| 10 MB log open | slow (widget limit) | ~110–170 ms |
| 100 MB / 850K lines open | not practical | ~0.45–1 s (load ≈ 210 ms) |
| Frame (paint + present) | — | median 1.5–1.8 ms |

`NOTEPAD_PROFILE=1` prints startup markers to stderr; `NOTEPAD_INSTANCE=x`
runs a separate instance (own mutex/window class) for testing. Settings,
session and drafts are still shared: point `APPDATA` and `LOCALAPPDATA` at
scratch folders too.

## Scope

Keep: tabs + session restore, syntax highlighting,
find/replace (regex, incremental), go to line, folding, bookmarks,
column (Alt+drag) selection, multi-cursor, word wrap, whitespace view,
zoom, encoding/EOL preservation and conversion, external-change reload.

Editing extras: command palette (Ctrl+Shift+P), Ctrl+D next occurrence,
move/duplicate lines, smart indent, comment toggle, settings as a file
(Ctrl+, opens `settings.ini`; saving applies it).

Also: split view (same file twice with independent carets, or two files as
a joined rail row), drag-reorder in the rail, welcome page.

Out (add only if genuinely missed): LSP, plugins, macros, multi-file find,
minimap.

## Replace Windows Notepad

`platform/notepad.rs` sets a `Debugger` value under Image File Execution
Options for `notepad.exe` (every filter subkey on Windows 11). The key is
machine-wide, so the app starts itself elevated with `--redirect-notepad
on|off`; that process writes or removes the values and exits. Restoring
removes only values that point at notepad-rs.

`platform/explorer.rs` adds the right-click entry, Open with and Default apps
registration, all per user. It never sets itself as a default.

On hold: installer.
**Never** overwrite `C:\Windows\System32\notepad.exe`.

## History

Phases 0–3 were built on GPUI + gpui-component (commit `e278486`, branch
`main`). The native rewrite is on `native-rewrite`.

## In-editor picker

Open, Save As and Open Folder use `app/picker.rs`, not `IFileDialog`.
The OS dialog was the slowest, least on-brand surface left (a second
COM-heavy window, its own nested message loop, a light-mode frame on a
dark app). The picker is ~500 lines drawn with the same chips and ink as
everything else: places + drives, a clickable path, Name / Modified / Size,
keyboard first. Hidden and system entries are skipped like Explorer's
default view. Save As confirms before replacing a file.

## Secret masking

`text/secrets.rs` finds values, never keys, on one line: known token
formats; values assigned to secret-ish keys in any syntax (`KEY=`, `"key":`,
`key:`, `=>`), skipping placeholders, `$ENV` references and bare
identifiers (`auth: AuthConfig` is code); URL passwords; and a generic net
for random-looking strings. "Random-looking" means mixed case + digits,
entropy >= 3.5 bits, and under 40% of the string in word-like runs.
Identifiers such as `Win32_Graphics_DirectWrite` score 0.8+, keys and base64
score near 0. Detection runs once per line layout (cached with it), so it
costs nothing while scrolling.

A masked secret is replaced in its line's layout by an 8-cell placeholder
(its length is part of the secret); the char <-> layout map routes the
secret's columns to the placeholder, so carets, clicks and copy/paste work
on the real text. A
secret is drawn plainly while a caret or selection touches it, or when its
line is pinned from the gutter eye (keyed by a hash of the secret, so the
pin survives edits elsewhere).

## Outline (Go to Symbol, sticky scroll)

`text/outline.rs` lists definition node kinds per language (not queries,
so a kind a grammar lacks never matches). Go to Symbol walks the whole tree
once when `@` is typed. Sticky scroll walks *up* from the node at the top
visible line, so it costs a few parent hops per frame regardless of file
size; pinned lines borrow one-line highlights when they sit above the
highlighted window.

## Terminal

A shell on Windows' pseudoconsole (ConPTY), drawn by us. ConPTY does the
hard part (it runs the console and speaks VT), so the emulator only has to
render what ConPTY and CLI tools emit: `term/screen.rs` is a cell grid fed
by the `vte` parser, with scroll regions, the alternate screen, 256 / true
color, DEC line drawing, and OSC title / working-folder reports. There is
no reflow: on resize ConPTY repaints.

Three threads per session: one drains output (ConPTY stalls if nobody
reads), one writes input (a large paste never blocks the UI), one waits for
exit. Output is posted to the UI thread and coalesced into one repaint per
wake, so a flood of lines costs a frame, not a frame per chunk.

Painting: runs of one style become one DirectWrite layout placed at their
column, so text never drifts off the grid. Wide and fallback characters
(CJK, emoji, symbols) are drawn alone, centred in their cells.
Private-use glyphs (Nerd Font prompt icons) use an installed Nerd Font.
Box-drawing and block characters are strokes and fills spanning the whole
cell, so frames join across rows at any line height. Colors under a
minimum contrast against their background lean toward the text color, so
prompts themed for dark backgrounds stay readable on Light.

Input: special keys are encoded here (cursor / keypad modes, modifiers,
Ctrl+letter, Alt as ESC prefix); characters arrive through WM_CHAR, so IME
and AltGr work. Alt pressed alone goes to the terminal (no menu overlay).

Prompt: for PowerShell the shell starts with `-NoExit -EncodedCommand`
(no script file, so no execution-policy prompt): it runs after the
profile, resets prompt-engine key handlers, and defines a one-line prompt
that emits OSC 133 (A prompt, B input, D;exit;ms result) plus OSC 9;9
(folder) and OSC 0 (title). cmd gets the same marks through `PROMPT`.
The screen pins each A on its line (`Line::mark`, which travels into
scrollback) and writes the D result back onto the previous prompt's line;
the page draws marks as a margin square, a tinted row and a chip. The
arrow's accent arrives as `NOTEPAD_ACCENT`, set in the shell's own
environment block (the app's environment is never modified).
