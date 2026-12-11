# notepad-rs — Design Doc

A mini-Notepad++ for Windows: a fast, native, single-exe text/code editor in pure
Rust on GPUI, eventually installed as the default Notepad replacement.
Working title `notepad-rs` (rename anytime — everything funnels through the
window title / binary name).

## Decisions made

| Decision | Choice |
| --- | --- |
| Language / GUI | Rust + GPUI (via `gpui-kit` 0.13 facade) |
| Editor widget (v1) | `gpui-component`'s `Editor` / `EditorState` — bootstrap fast, replace only if it fights us |
| Platform | Windows only (x86_64 MSVC) |
| Replacing system Notepad | Staged, last. Build a solid editor first, decide replacement mechanics later |
| Look | **Compact, minimal, dark, squared-off — like Zed** (see below) |
| Window chrome | Custom squared title bar (`TitleBar::window_options()` + `TitleBar`): no OS title bar, tab strip merged into the **28px** title row, custom square 28×28 traffic-light controls (platform hit-tested, `window_controls(false)` + own buttons), drag-to-move, double-click maximize, brand crab icon (`assets/brand/`) in the title bar and embedded in the exe via winres. Theme radius 0 is **not** enough on Windows 11 — DWM still rounds, so `main.rs` also sets `DWMWA_WINDOW_CORNER_PREFERENCE=DWMWCP_DONOTROUND` on the HWND at creation (screenshot-verified square corners) |

## Design language: Zed-like, squared, dark, dense

The whole UI should feel like Zed's chrome shrunk into a Notepad:

- **Squared off everywhere.** Corner radius 0 on *everything*: theme
  `radius`/`radius_lg`/`window_radius` = 0, no `rounded_*` in our own divs,
  square tabs, square scrollbars, square buttons/menus, no pill shapes.
- **Dark only (v1).** Force `ThemeMode::Dark`; the editor never renders a
  light flash. (Follow-system can come back later as a setting.)
- **Compact density.** Tab strip ≈ 30px, status bar ≈ 24px, 12px UI text,
  13px mono editor text, 1px borders, tight horizontal padding. No wasted
  whitespace, no big click targets.
- **Flat, border-defined surfaces.** No shadows/elevation (`theme.shadow =
  false`). Panels separate by 1px borders and slightly different dark fills,
  never by drop shadow or large radius.
- **Quiet chrome.** Muted gray text for inactive tabs/labels, near-white for
  active text, one restrained accent color. The text is the loudest thing.

Working palette tokens (spike values, become `theme.rs` later):

| Token | Hex | Used for |
| --- | --- | --- |
| `bg` | `#17181A` | window / tab strip / status bar |
| `surface` | `#1E1F22` | inactive tab, panels |
| `editor_bg` | `#212226` | active tab + editor area |
| `border` | `#2E2F33` | 1px dividers |
| `text` | `#DCDCDC` | primary text |
| `muted` | `#8A8D93` | inactive tabs, status bar |
| `accent` | `#5B8DEF` | caret-adjacent highlights, active indicators |

Fonts: UI = system UI font (Segoe UI on Windows); editor/gutter = monospace
(probe order ends at Consolas / Cascadia Mono — both ship with Windows).

## Scope: what "mini Notepad++" means

Keep (the Notepad++ soul):

- Tabs (dirty dot, middle-click close) + session restore
- Syntax highlighting (tree-sitter grammars, selected set)
- Find / Replace (+ regex, incremental find) — Windows/Notepad++ shortcuts
- Go-to-line, code folding, bookmarks
- Word wrap toggle, show whitespace/EOL, indent guides
- Column (Alt-drag) selection — signature Notepad++ move
- Split view, zoom (Ctrl+wheel / Ctrl+±)
- Status bar: Ln/Col, selection size, encoding, line ending, language
- CRLF ↔ LF ↔ CR conversion, encoding conversion

Cut for v1 (add only if genuinely missed): LSP, macros, plugins, FTP,
hex mode, multi-file find/replace, document map, function list, own editor
widget (unless the escape hatch below triggers).

## The layer we own: documents, encoding, line endings

`gpui-component`'s editor owns the rope internally and exposes text as
`SharedString`. We wrap each `EditorState` in a `Document` that owns the
file-level truth the editor doesn't:

```text
Document {
    editor: Entity<EditorState>,
    path: Option<PathBuf>,
    encoding: Encoding,        // Utf8 | Utf8Bom | Utf16LeBom | Windows1252 | detected label
    line_ending: LineEnding,   // Crlf | Lf | Cr (dominant, preserved per file)
    dirty: bool,
}
```

Rules:

- **Open:** read bytes → detect BOM (UTF-8/UTF-16LE) → else try UTF-8 →
  fall back to Windows-1252 (`encoding_rs`; ANSI codepage refinement later).
- **Normalize in memory, restore on save:** detect dominant EOL, hand the
  editor LF text, convert back to the file's EOL + encoding (+BOM) on save.
  Never silently rewrite a file's encoding/EOL.
- **Save:** encode from the editor's string; write atomically-ish
  (temp file + rename when the path is writable) so a crash mid-save can't
  truncate the original. Failure surfaces in the status bar, file untouched.

This layer is also what makes the editor replaceable: if we ever drop
`gpui-component`'s editor for our own GPUI element, `Document` survives.

## Editor escape hatch (pre-agreed trigger)

`gpui-component`'s editor is the fast path, not a marriage. Replace it with a
custom GPUI element (ropey buffer + virtualized visible-line rendering +
tree-sitter, byte offsets internally, UTF-16 only at the IME boundary) if
any of these spike/Phase-2 checks fail:

1. Cannot preserve/restore CRLF + encoding round-trip via the `Document` layer.
2. Column selection or bookmarks can't be expressed acceptably.
3. Large-file behavior (open/scroll/type in a ~100 MB log) is visibly bad —
   note the base editor's own docs target roughly ≤50K lines.
4. IME (CJK input) misbehaves on Windows.

## Phases

- **Phase 0 — Spike (built).** `gpui-kit` 0.13 hello-editor: window,
  dark squared theme, tab-strip/status-bar chrome, one `Editor` preloaded
  with Rust sample text. Verified on this machine: `cargo build` clean,
  window opens titled `notepad-rs`, editor renders with tree-sitter Rust
  highlighting. Typing-by-automation was inconclusive (another app kept
  stealing foreground) — manual type/select/undo check still open.
  Custom squared title bar is in: OS title bar gone, merged tab/title row,
  square traffic lights at top-right (screenshot-verified; close via
  `WM_CLOSE` exits cleanly — min/max/drag use the same platform hit-test
  areas).
- **Phase 1 — Real editor (built).** File open/save/save-as (dialogs,
  CLI args, drag-drop), tabs in the title bar + dirty tracking (snapshot
  compare on change), wrap toggle (Alt+Z), live status bar (Ln/Col,
  selection size, language, encoding, EOL, wrap), `Ctrl+N/O/S/Shift+S/W/
  Tab/Shift+Tab` bindings. Encoding/EOL round-trip is unit-tested
  (byte-identical for UTF-8/CRLF, UTF-8 BOM, UTF-16LE BOM, Windows-1252,
  CR). Screenshot-verified: multi-file launch, tab activation, Python +
  CRLF detection. NOT yet verified by automation: native dialogs,
  drag-drop, built-in editor find/replace (Ctrl+F) — keystroke automation
  is unreliable on this machine. Still to do: goto-line overlay
  (`set_cursor_position` API identified), dirty-close confirmation,
  atomic save.
- **Phase 2 — Documents done right (built).** Encoding/EOL round-trip tests
  (byte-identical: UTF-8/CRLF, UTF-8 BOM, UTF-16LE BOM, Windows-1252, CR),
  session restore (`%APPDATA%\notepad-rs\session.json`, paths+cursors+active),
  crash-recovery drafts (`%LOCALAPPDATA%\notepad-rs\recovery\`, rebuilt
  debounced, re-applied dirty on startup), settings (`settings.json`:
  editor font size via Ctrl+=/-/0, session restore toggle), goto-line
  overlay (Ctrl+G), dirty-close prompts (tab + window, drafts make
  "close without saving" lossless), atomic save (temp+rename). Verified:
  session restore across relaunch, 28px title bar + icon screenshots, exe
  icon extraction. Not automation-verified: goto overlay interaction,
  dirty prompts, draft restore.
  Daily-use correction (final semantics — Windows 11 Notepad model):
  every restart picks up where it left off (settings v3: session + draft
  restore ON by default, toggleable in Settings), dirty state intact via
  recovery drafts, and a **single instance** (named-pipe forwarding: every
  launch adds tabs to the one window, never a new window per file). Close
  prompts are custom in-app dialogs (Save / Don't Save / Cancel, squared
  dark) — "Don't Save" discards the draft permanently; never a native OS
  prompt. Verified end-to-end: forwarding, custom prompt, discard,
  restore.
- **Phase 3 — Notepad++ soul (built).** Own title bar (the component
  TitleBar's Drag control-area swallowed all clicks on Windows — tabs and
  controls were dead; replaced with a custom 28px row: Drag area on the
  empty spacer only (Windows HTCAPTION → native drag loop + native
  double-click maximize toggle; GPUI's `start_window_move` is a no-op and
  `zoom_window` never restores on Windows), mac-style plain square traffic lights at the right
  edge, no glyphs, brand-icon menu button). App menu + settings panel
  (font size, theme Dark/Light with persisted `Palette`, session toggle).
  Folding (widget `fold_all`/`unfold_all` via menu), bookmarks (gutter
  decoration bars via `GutterDecorationCollection`, Ctrl+F2/F2/Shift+F2,
  screenshot-verified), column selection (native in the widget, Alt+drag).
  Darker grey palette. `windows_subsystem` GUI (no console; PE-verified).
  Deferred: split view (widget is one entity per document — needs a second
  synced editor, revisit if the widget grows a clone/view API).
- **Phase 4 — Replace Notepad** *(ON HOLD — last, by user decision: daily-use
  feedback first; only start when the editor is proven in real use)*: installer,
  default-app registration (`.txt .log .md .json .ini …` via Settings-flow
  ProgID `UserChoice`), `App Paths\notepad.exe` redirect so
  `Win+R → notepad` opens ours, single-instance forwarding
  (`notepad file.txt` lands as a tab in the running window).
  **Never** overwrite `C:\Windows\System32\notepad.exe`.

## Module layout (target)

```text
src/
  main.rs       entry: gpui-kit app, theme setup, open_window, CLI args
  app.rs        window view: tab strip + editor area + status bar layout
  document.rs   Document { editor entity, path, encoding, EOL, dirty }
  encoding.rs   BOM/codepage detection, decode/encode (encoding_rs)
  session.rs    restore tabs/cursor; recovery drafts
  settings.rs   JSON settings load/save
  theme.rs      squared-dark tokens (radius 0, palette, fonts, density)
```

Spike keeps everything in `main.rs` until Phase 1 splits it.

## Keyboard map target (Notepad++ conventions)

`Ctrl+N/O/S/Shift+S/W/Tab/F/H/G`, `F3`/`Shift+F3` find next/prev,
`Ctrl+F2` bookmark, `F2` next bookmark, `Alt+drag` column select,
`Ctrl+±/0` zoom reset, `Ctrl+A` select all. Editor-internal keys
(undo/redo/arrows/Home/End/word-jumps) come from the widget.

## Risks

- **API churn:** `gpui-kit`/`gpui-component` move fast (0.13 now, breaking
  minors). Mitigate: pin versions, commit `Cargo.lock`, keep editor usage
  behind `Document` so a swap is local.
- **Editor ceiling:** ~50K-line guidance in the base editor docs; validate
  with a big log in Phase 1 before falling in love.
- **Build weight:** first GPUI build is slow and toolchain-sensitive
  (MSVC + Windows SDK). Phase 0 proves the machine before anything else.
- **IME:** must be hand-tested with a CJK IME in Phase 1; can't be unit-tested.
