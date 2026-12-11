# notepad-rs — Design

A mini Notepad++ that feels like a very lite Zed: native, single exe,
instant start, squared/dense/dark UI, and an editor that stays fast on
100 MB logs. Windows only.

## Decisions

| Decision | Choice | Why |
| --- | --- | --- |
| UI stack | Our own: Win32 window + Direct2D/DirectWrite (`gfx`), immediate-mode painting with per-frame hit regions | GPUI cost 270–480 ms platform init + 200–300 ms gpui-kit init and a 62 MB exe. Same GPUI look, ~10× faster start |
| Renderer | Software Direct2D target (`NOTEPAD_GPU=1` opts into hardware) | Creating a hardware target loads the GPU driver: ~400 ms cold. Editor frames are 1–2 ms in software |
| Editor | Own (lite-Zed): ropey rope, transactional undo, multi-cursor, only visible lines laid out | gpui-component's editor targeted ≤50K lines; ours opens a 100 MB / 850K-line log |
| Highlighting | tree-sitter (curated grammars, viewport-only queries) + a tiny line-based "lite" highlighter for SQL/INI/Batch/PowerShell/Log | The SQL grammar alone was 13 MB of tables |
| Look | GPUI "Default Dark/Light" tokens, Cascadia Mono 13/20, 1px borders, radius 0, Windows caption buttons | Matches the previous app; mac traffic lights replaced by native-style buttons |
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
  ui/              theme tokens, text input widget
  platform/        Win32: window + input + custom frame, clipboard, dialogs, single instance
  app/
    mod.rs         App (platform Handler): tabs, input routing, commands
    commands.rs    one table → keymap, menus, command palette
    document.rs    file I/O, encoding/EOL, atomic save, external-change reload
    session.rs     settings.ini, session.txt, recovery drafts, GPUI-era migration
    chrome.rs      title bar (menus, tabs, caption buttons), status bar
    overlays.rs    menus, find/replace bar, palette, go to line, prompt
```

Rules that keep it fast and correct:

- **Viewport-only work.** Layouts, highlighting, smart highlight and bracket
  matching only touch visible lines. Lines over 4K chars are laid out in a
  window around the horizontal scroll.
- **One edit path.** Every change is `Buffer::transact` → one undo step →
  edit log → tree-sitter `Tree::edit`, fold/bookmark shifting.
- **No re-entrancy.** The app lives in a `RefCell`; anything that pumps
  messages (file dialogs, `DestroyWindow`) runs through `window::defer`.
- **Startup is parallel.** Fonts and the active tab's tree-sitter compile +
  parse run on background threads while the window and render target are
  created. The icon is raw BGRA (no WIC/COM).
- **Never block typing.** Recovery drafts write from an O(1) rope clone on a
  background thread (synchronously only on exit/shutdown).

## Performance (measured, Ryzen desktop, noisy)

| | GPUI version | Now |
| --- | --- | --- |
| Process start → window shown | 580–880 ms | 75–150 ms |
| Exe size | 62 MB | 22.5 MB |
| 10 MB log open | slow (widget limit) | ~110–170 ms |
| 100 MB / 850K lines open | not practical | ~0.45–1 s (load ≈ 210 ms) |
| Frame (paint + present) | — | median 1.5–1.8 ms |

`NOTEPAD_PROFILE=1` prints startup markers to stderr; `NOTEPAD_INSTANCE=x`
runs an isolated instance (own mutex/window class) for testing.

## Scope

Keep (the Notepad++ soul): tabs + session restore, syntax highlighting,
find/replace (regex, incremental), go to line, folding, bookmarks,
column (Alt+drag) selection, multi-cursor, word wrap, whitespace view,
zoom, encoding/EOL preservation and conversion, external-change reload.

Lite-Zed touches: command palette (Ctrl+Shift+P), Ctrl+D next occurrence,
move/duplicate lines, smart indent, comment toggle, settings as a file
(Ctrl+, opens `settings.ini`; saving applies it).

Out (add only if genuinely missed): LSP, plugins, macros, split view,
multi-file find, minimap, tab drag-reorder.

## Phase 4 — replace Notepad (on hold)

Installer, default-app registration, `App Paths\notepad.exe` redirect.
**Never** overwrite `C:\Windows\System32\notepad.exe`.

## History

Phases 0–3 were built on GPUI + gpui-component (commit `e278486`, branch
`main`). The native rewrite is on `native-rewrite`.
