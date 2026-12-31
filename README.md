<p align="center">
  <img src="assets/brand/icon-128.png" width="96" alt="notepad-rs">
</p>

<h1 align="center">notepad-rs</h1>

<p align="center">
  A native text editor for Windows.<br>
  Git, a terminal and optional ACP.
</p>

<p align="center">
  <b>~100 ms</b> to a painted window · <b>20 MB</b> single exe · opens <b>100 MB</b> logs · native Win32 + Direct2D
</p>

![The canvas: just your text](docs/screenshots/canvas.png)

## The idea

Most editors still wear the 1995 layout: menus, then tabs, then a status
bar, then window buttons. notepad-rs keeps only the text and puts
everything else one gesture away.

- **Canvas.** Text runs edge to edge; a few hand-drawn chips float over it:
  the breadcrumb, a `Ctrl K` pill and squared traffic lights on top, and
  `line:col`, size and language at the bottom (click them to change).
- **Rail on demand.** Rest the pointer on the left edge and the explorer
  slides in: open files and the open folder in one view, with a filter box.
  `Ctrl+B` pins it. Drag to reorder, drag onto the page to split.
- **One command bar.** `Ctrl+K`: type a file name, `>` for commands, `@` for
  a symbol in this file, `:42` to jump to a line, `/text` to find, `#text`
  to search the whole folder.
- **Sticky scroll.** The function, class or Markdown section you're inside
  stays pinned at the top; click a pinned line to jump to it.
- **Alt still works.** Tap `Alt` and the breadcrumb turns into the classic
  File / Edit / Selection / View menus.
- **No OS dialogs.** Open, Save As and Open Folder are drawn in the editor,
  laid out like File Explorer.

## Tour

| | |
| --- | --- |
| ![Open files rail with a split pair](docs/screenshots/rail.png) | ![Command bar](docs/screenshots/command-bar.png) |
| **Rail.** Open files and the folder tree in one explorer, with a filter that searches the whole folder. | **Command bar.** Most recently used files first; `Enter` flips back to the previous file. |
| ![Floating find panel](docs/screenshots/find.png) | ![Light theme](docs/screenshots/light.png) |
| **Find.** Incremental, case / whole word / regex, match ticks on the scrollbar, replace one or all. | **Light theme.** GPUI Default Light; one neutral grey ramp per theme. |
| ![Markdown preview](docs/screenshots/markdown.png) | ![Find in folder results](docs/screenshots/search-results.png) |
| **Markdown preview.** The eye chip opens a live preview beside the text: tables, local images, clickable links that open the file they point to. | **Find in folder.** `#text` searches every file in the open folder; results open as a tab, and `Enter` on a line jumps there. |
| ![Secret masking](docs/screenshots/secrets.png) | ![Rose theme](docs/screenshots/rose.png) |
| **Secret masking.** API keys, tokens and passwords show as square dots. Click into one to edit it; the eye after the line number pins a line visible. | **Rose theme.** Wine canvas, petal text, rose accent. Also Dark and Light. |
| ![File picker](docs/screenshots/picker.png) | ![Welcome page](docs/screenshots/welcome.png) |
| **File picker.** Places, drives, a clickable path, Name / Modified / Size. Type to filter or paste a path. | **Welcome.** Brand, version and the few keys worth knowing; reopen it any time from the command bar. |

![Terminal page with two sessions](docs/screenshots/terminal.png)

**Terminal.** `` Ctrl+` `` opens your shell in place of the text, in the open
folder (or the current file's folder). Sessions sit in chips, keep running
when the page is closed, and frames from TUIs are drawn as crisp strokes.


## What it does

- **Editing:** multi-cursor (`Ctrl+D`, `Ctrl+Alt+↑/↓`,
  `Ctrl+click`), `Alt+drag` column select, smart indent, comment toggle,
  move / duplicate / delete lines, bracket matching, smart
  highlight of the selected word, expand / shrink selection by syntax.
- **Small tools:** UPPER / lower / Title / snake_case / camelCase and
  Base64 / URL encode and decode on the selection (command bar). The footer
  counts what you select (cursors, lines, chars, words). Color literals in
  CSS, JSON, TOML, YAML, INI and HTML get a small swatch.
- **Highlighting and view:** tree-sitter highlighting for 20+ languages (plus a tiny
  highlighter for SQL, INI, Batch, PowerShell and logs), folding, bookmarks,
  word wrap, whitespace view, zoom, split view.
- **Files done right:** UTF-8 (± BOM), UTF-16 LE/BE and Windows-1252 with
  CRLF / LF / CR preserved byte-for-byte; atomic saves; reloads files changed
  on disk.
- **Never lose text:** like Windows 11 Notepad, tabs and unsaved edits come
  back on the next start.
- **Big files:** only visible lines are laid out and highlighted; a 100 MB,
  850K-line log loads in about 0.2 s of work.
- **Secrets stay secret:** known token formats (GitHub, OpenAI, Anthropic,
  AWS, Slack, Stripe, JWTs...), values of `password` / `token` / `api_key`
  style keys in any syntax, URL passwords and random-looking strings are
  drawn as a fixed 8-dot chip (the length stays hidden too), so screen
  sharing an `.env` is safe.
- **Pages, one way:** source control, terminal and agent each have a chip
  at the front of the footer that is always there and toggles its page
  (accent while open); their shortcuts toggle the same way.
- **Lite git:** `Ctrl+Shift+G` (or the branch chip in the footer) opens
  source control in place of the text: stage / unstage, diffs, commit,
  branch switch / create, pull, push. Change bars in the gutter, status
  letters in the rail. Uses your installed `git`.
- **Agents:** `Ctrl+Shift+A` opens Claude Code or opencode as a full page
  over the Agent Client Protocol. A composer with `@file` mentions and
  `/commands`, a session panel (activity, context use, plan, files
  changed), permission prompts, and Keep / Revert for every file the agent
  wrote. Threads take their name from the agent or your first message, and
  the trash icon on a thread (hover) deletes it from the lists;
  long thread and past-thread lists fold behind "N more" and the panel
  scrolls. Agents are command lines in `settings.ini`
  (`agent.claude = npx -y @agentclientprotocol/claude-agent-acp`,
  `agent.opencode = opencode acp`).
- **Terminal:** `` Ctrl+` `` opens PowerShell 7 (or Windows PowerShell /
  cmd, or `terminal_shell` from settings) on Windows' pseudoconsole, in
  the open folder, else the current file's folder; hover a folder in the
  rail for a terminal right there. Our own VT screen: 256 / true color,
  styles, alternate screen (MS Edit, vim, less), 10K lines of scrollback,
  selection and copy / paste, Nerd Font prompt icons when one is
  installed, and colors kept readable on every theme. Several sessions run
  side by side and keep running while the page is closed; the terminal
  chip in the footer toggles the page.
- **Its own prompt:** PowerShell and cmd get one quiet line (folder,
  branch, an accent arrow) after your profile loads. Shell-integration
  marks let the terminal draw the rest: a status square per command, a
  tinted row where each command starts, and its time and exit code as a
  chip. `terminal_prompt = own` keeps your profile's prompt (oh-my-posh
  and the like); Windows Terminal is untouched either way.
- **Logs:** `follow` in the footer (or *Follow File*) tails a growing file
  like `tail -f`; errors and warnings are colored.
- **Small comforts:** *Format / Minify JSON*; `F5` inserts the time and
  date like Notepad; indentation (tabs, 2 or 4 spaces) is detected per
  file; `file:42:7` works on the command line and in `Ctrl+K`; files
  reopen at their last caret; `Ctrl+Shift+T` reopens closed files.

## Keys

| | |
| --- | --- |
| Anywhere | `Ctrl+K` / `Ctrl+P` go to file · `Ctrl+Shift+O` go to symbol · `Ctrl+Shift+G` source control · `Ctrl+Shift+A` agent · `` Ctrl+` `` terminal · `Ctrl+Shift+P` commands · `Ctrl+B` pin rail · `Alt` menu · `Ctrl+,` settings |
| Files | `Ctrl+N` new · `Ctrl+O` open · `Ctrl+S` save · `Ctrl+Shift+S` save as · `Ctrl+W` close · `Ctrl+Shift+T` reopen closed · `Ctrl+Tab` next |
| Find | `Ctrl+F` find · `Ctrl+H` replace · `F3` / `Shift+F3` next/prev · `Alt+C/W/R` case/word/regex · `Ctrl+G` go to line |
| Multi-cursor | `Ctrl+D` next occurrence · `Ctrl+Shift+L` all occurrences · `Ctrl+Alt+↑/↓` add caret · `Esc` single caret |
| Selection | `Alt+Shift+→` expand by syntax (word → expression → brackets → block…) · `Alt+Shift+←` shrink |
| Lines | `Alt+↑/↓` move · `Ctrl+Shift+D` duplicate · `Ctrl+Shift+K` delete · `Ctrl+L` select · `Ctrl+/` comment |
| Split | `Ctrl+\` split / unsplit · `F6` other pane · drag a file from the rail onto the page |
| Terminal | `` Ctrl+` `` open / close · `Ctrl+Shift+T` new session · `Ctrl+Shift+W` close session · `Ctrl+Tab` next session · `Ctrl+C` copy (with a selection, else interrupt) · `Ctrl+V` / right-click paste · `Shift+PgUp/PgDn` history |
| View | `Alt+Z` wrap · `Ctrl+=` / `Ctrl+-` / `Ctrl+0` zoom · `Ctrl+Shift+[` / `]` fold · `Alt+0` fold all · `Ctrl+F2` / `F2` bookmarks |

Settings live in `settings.ini` (`Ctrl+,` opens it in a tab; saving applies
it): font size, theme (`dark`, `light`, `rose`), wrap, whitespace, session
restore, rail, secret masking, sticky scroll, terminal shell and prompt.

### Open files from File Explorer

*Add to File Explorer* (command bar or File menu) puts *Open with notepad-rs*
on the right-click menu and lists notepad-rs in Windows' Default apps, where
you can make it the default for text and code files. On Windows 11 the entry
is under *Show more options*. The same command removes it.

### Replace Windows Notepad everywhere

File associations cover double-clicks. To also catch `notepad` in Win+R,
right-click > *Edit* on scripts, and apps that launch Notepad themselves,
run *Replace Windows Notepad* from the command bar (`Ctrl+Shift+P`) or the
File menu. Windows asks for administrator approval once. The same command
restores Notepad; do that before you move, delete or uninstall notepad-rs.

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

## License

MIT. See [LICENSE](LICENSE).
