//! Agent page (Ctrl+Shift+A): a coding agent (Claude Code, opencode, any
//! ACP agent) as a full page in place of the text, like the file picker.
//!
//! The agent edits through us (fs/read_text_file sees unsaved buffers,
//! fs/write_text_file lands as an undoable edit and is saved), asks before
//! risky tools (permission cards), and every file it wrote stays listed
//! above the prompt with Keep / Revert until you decide.
//!
//! The session keeps running when the page is closed; the footer shows
//! when it's working or needs you.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::acp::{self, AgentMsg, Conn};
use super::git::{self, DiffLine};
use super::markdown::Cache;
use super::*;
use crate::gfx::{Align, Color, Font, Icon};
use crate::platform::window::{Host, Mods};
use crate::text::buffer::{EditKind, Selection};
use crate::ui::input::InputKey;
use crate::ui::textarea::TextArea;

use super::folder::FolderTree;

#[derive(Clone, PartialEq)]
pub enum State {
    Starting,
    Ready,
    Working,
    NeedsAuth,
    Failed(String),
}

/// How a new thread starts.
pub enum Resume {
    /// The last thread with this agent in this folder.
    Last,
    /// A specific past session.
    Id(String),
    Fresh,
}

/// A session config option (`select` only): model, effort, mode...
#[derive(Clone)]
struct ConfigOpt {
    id: String,
    name: String,
    category: String,
    current: String,
    /// (value, name)
    options: Vec<(String, String)>,
}

#[derive(Clone, PartialEq)]
enum PickKind {
    Config(String),
    Mode,
    Model,
}

/// A picker in the composer toolbar.
struct Picker {
    kind: PickKind,
    label: String,
    icon: Icon,
    options: Vec<(String, String)>,
    current: Option<String>,
    is_mode: bool,
}

fn parse_config(v: &Value) -> Vec<ConfigOpt> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter(|o| o["type"].as_str().unwrap_or("select") == "select")
                .map(|o| {
                    let mut options = Vec::new();
                    for x in o["options"].as_array().into_iter().flatten() {
                        // Grouped options carry their own `options`.
                        match x["options"].as_array() {
                            Some(inner) => options.extend(inner.iter().map(|y| (y["value"].as_str().unwrap_or("").to_string(), y["name"].as_str().unwrap_or("").to_string()))),
                            None => options.push((x["value"].as_str().unwrap_or("").to_string(), x["name"].as_str().unwrap_or("").to_string())),
                        }
                    }
                    ConfigOpt {
                        id: o["id"].as_str().unwrap_or("").to_string(),
                        name: o["name"].as_str().unwrap_or("").to_string(),
                        category: o["category"].as_str().unwrap_or("").to_string(),
                        current: o["currentValue"].as_str().unwrap_or("").to_string(),
                        options,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Pickers to show: the mode first, then the agent's config options in
/// their order (model, effort...), then legacy models.
fn pickers(page: &AgentPage) -> Vec<Picker> {
    let mut v = Vec::new();
    let cfg_mode = page.config.iter().any(|c| c.category == "mode");
    let cfg_model = page.config.iter().any(|c| c.category == "model");
    let name_of = |opts: &[(String, String)], cur: &Option<String>| cur.as_ref().and_then(|c| opts.iter().find(|o| &o.0 == c)).map(|o| o.1.clone());
    if !cfg_mode && !page.modes.is_empty() {
        v.push(Picker { kind: PickKind::Mode, label: name_of(&page.modes, &page.mode).unwrap_or_else(|| "Mode".into()), icon: Icon::Pin, options: page.modes.clone(), current: page.mode.clone(), is_mode: true });
    }
    for c in &page.config {
        let cur = name_of(&c.options, &Some(c.current.clone())).unwrap_or_else(|| c.current.clone());
        let (icon, label) = match c.category.as_str() {
            "mode" => (Icon::Pin, cur),
            "model" => (Icon::Spark, cur),
            "thought_level" => (Icon::Clock, format!("Effort: {cur}")),
            _ => (Icon::Replace, format!("{}: {cur}", c.name)),
        };
        v.push(Picker { kind: PickKind::Config(c.id.clone()), label, icon, options: c.options.clone(), current: Some(c.current.clone()), is_mode: c.category == "mode" });
    }
    if !cfg_model && !page.models.is_empty() {
        v.push(Picker { kind: PickKind::Model, label: name_of(&page.models, &page.model).unwrap_or_else(|| "Model".into()), icon: Icon::Spark, options: page.models.clone(), current: page.model.clone(), is_mode: false });
    }
    v
}

enum Pend {
    Init,
    /// session/set_config_option (the reply carries every option).
    Config,
    /// session/list of past sessions.
    List,
    NewSession,
    /// session/load of a remembered thread.
    Load(String),
    Prompt,
    Auth,
    /// set_mode / set_model: only errors matter.
    Setting,
}

/// A file the agent wrote this session.
struct Edit {
    path: PathBuf,
    /// Text before the agent's first write (None: it created the file).
    before: Option<String>,
    after: String,
    /// Some(true) kept, Some(false) reverted.
    decided: Option<bool>,
}

#[derive(Default)]
struct Md {
    cache: Option<Cache>,
    built: (usize, u32),
    id: u64,
}

enum Item {
    User { text: String, md: Md, msg: Option<String> },
    Agent { text: String, md: Md, msg: Option<String> },
    Thought { text: String, md: Md, open: bool },
    Tool {
        id: String,
        title: String,
        kind: String,
        status: String,
        locations: Vec<(PathBuf, Option<usize>)>,
        diffs: Vec<(PathBuf, Option<String>, String)>,
        output: String,
        /// What the tool was asked to do (command, path, query...).
        input: String,
        open: bool,
    },
    Plan(Vec<(String, String)>),
    Permission { rpc: Value, title: String, options: Vec<(String, String, String)>, answer: Option<String> },
    Notice { text: String, error: bool },
    /// End of a turn: duration, tool calls, context growth, cost.
    Stats { secs: f32, tools: usize, tokens: Option<i64>, cost: Option<String> },
}

/// One visual row of the conversation.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    /// The agent's name above its turn.
    Label,
    Item(usize),
    /// A run of tool calls folded into one line: (first item, count).
    Group(usize, usize),
    /// The agent is still working.
    Typing,
}

#[derive(Clone, Copy, PartialEq)]
enum PopKind {
    Mention,
    Command,
}

/// The `@file` / `/command` completion list above the composer.
struct Popup {
    kind: PopKind,
    /// Where the token being completed starts.
    start: usize,
    /// (label, text to insert, detail)
    items: Vec<(String, String, String)>,
    sel: usize,
    loading: bool,
}

struct Review {
    title: String,
    lines: Vec<DiffLine>,
    scroll: f32,
    /// Index into `edits` when this is an applied edit (Keep / Revert).
    edit: Option<usize>,
}

pub struct AgentPage {
    pub name: String,
    cmd: String,
    /// Connection generation (stale messages are dropped).
    gen: u64,
    conn: Option<Conn>,
    pub state: State,
    session: Option<String>,
    pub cwd: PathBuf,
    pending: HashMap<u64, Pend>,
    items: Vec<Item>,
    input: TextArea,
    popup: Option<Popup>,
    history: Vec<String>,
    hist: Option<usize>,
    /// File index of the agent's folder (for @ mentions), built on demand.
    files: Option<FolderTree>,
    commands: Vec<(String, String)>,
    started: std::time::Instant,
    turns: usize,
    /// Context usage: (used, size, cost).
    usage: Option<(u64, u64, Option<String>)>,
    /// Session modes / models the agent offers: (id, name).
    modes: Vec<(String, String)>,
    mode: Option<String>,
    models: Vec<(String, String)>,
    model: Option<String>,
    /// Open picker dropdown (index into `pickers`).
    menu: Option<usize>,
    menu_scroll: f32,
    config: Vec<ConfigOpt>,
    /// Shown in the thread list (agent's title, else the first prompt).
    pub title: Option<String>,
    /// Thread to reopen once the agent is up.
    resume_id: Option<String>,
    can_list: bool,
    /// Past sessions from session/list: (id, title, updated).
    remote_past: Option<Vec<(String, String, String)>>,
    past_open: bool,
    /// The session panel scrolls when its content is taller than it.
    side_scroll: f32,
    side_rect: Rect,
    side_h: f32,
    /// Past entries shown last frame (click -> session id).
    past_view: Vec<String>,
    /// The agent can reload past sessions; accepts embedded text resources.
    can_load: bool,
    embedded: bool,
    /// Pick the remembered thread back up when the agent is ready.
    include_sel: bool,
    /// Last copied (item, code block or usize::MAX for the message).
    copied: Option<(usize, usize)>,
    /// Tool runs the user unfolded (first item index).
    open_groups: std::collections::HashSet<usize>,
    commands_open: bool,
    /// Turn in flight: start, tool calls so far, context used, cost.
    turn: Option<(std::time::Instant, usize, Option<u64>, Option<f64>)>,
    cost_amount: Option<f64>,
    scroll: f32,
    stick: bool,
    include_file: bool,
    edits: Vec<Edit>,
    review: Option<Review>,
    auth: Vec<(String, String, Option<String>)>,
    md_seq: u64,
    /// Clickable things from the last frame (links, locations).
    links: Vec<String>,
}

pub fn agent_title(name: &str) -> String {
    match name {
        "claude" => "Claude Code".into(),
        "opencode" => "opencode".into(),
        n => n.to_string(),
    }
}

fn text_of(content: &Value) -> Option<&str> {
    (content["type"] == "text").then(|| content["text"].as_str()).flatten()
}

impl AgentPage {
    fn push(&mut self, item: Item) {
        self.items.push(item);
        self.stick = true;
    }

    fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.push(Item::Notice { text: text.into(), error });
    }

    fn md(&mut self) -> Md {
        self.md_seq += 1;
        Md { cache: None, built: (usize::MAX, 0), id: (1 << 48) + self.md_seq }
    }

    fn answer_pending_permissions(&mut self) {
        for item in &mut self.items {
            if let Item::Permission { rpc, answer, .. } = item {
                if answer.is_none() {
                    if let Some(c) = &self.conn {
                        c.respond(rpc, json!({ "outcome": { "outcome": "cancelled" } }));
                    }
                    *answer = Some("cancelled".into());
                }
            }
        }
    }

    /// Modes / models from session/new or session/load.
    fn read_session_extras(&mut self, r: &Value) {
        if r.get("configOptions").map(|c| c.is_array()).unwrap_or(false) {
            self.config = parse_config(&r["configOptions"]);
        }
        if let Some(m) = r.get("modes").filter(|m| !m.is_null()) {
            self.modes = m["availableModes"]
                .as_array()
                .map(|a| a.iter().map(|x| (x["id"].as_str().unwrap_or("").to_string(), x["name"].as_str().unwrap_or("").to_string())).collect())
                .unwrap_or_default();
            self.mode = m["currentModeId"].as_str().map(str::to_string);
        }
        if let Some(m) = r.get("models").filter(|m| !m.is_null()) {
            self.models = m["availableModels"]
                .as_array()
                .map(|a| a.iter().map(|x| (x["modelId"].as_str().unwrap_or("").to_string(), x["name"].as_str().unwrap_or("").to_string())).collect())
                .unwrap_or_default();
            self.model = m["currentModelId"].as_str().map(str::to_string);
        }
    }

    fn set_mode(&mut self, id: String) {
        if let (Some(c), Some(sid)) = (&mut self.conn, self.session.clone()) {
            let rid = c.request("session/set_mode", json!({ "sessionId": sid, "modeId": id }));
            self.pending.insert(rid, Pend::Setting);
            self.mode = Some(id);
        }
    }

    fn set_model(&mut self, id: String) {
        if let (Some(c), Some(sid)) = (&mut self.conn, self.session.clone()) {
            let rid = c.request("session/set_model", json!({ "sessionId": sid, "modelId": id }));
            self.pending.insert(rid, Pend::Setting);
            self.model = Some(id);
        }
    }

    /// Choose `value` in picker `kind`.
    fn pick(&mut self, kind: &PickKind, value: String) {
        match kind {
            PickKind::Mode => self.set_mode(value),
            PickKind::Model => self.set_model(value),
            PickKind::Config(id) => {
                if let (Some(c), Some(sid)) = (&mut self.conn, self.session.clone()) {
                    let rid = c.request("session/set_config_option", json!({ "sessionId": sid, "configId": id, "value": value }));
                    self.pending.insert(rid, Pend::Config);
                    if let Some(o) = self.config.iter_mut().find(|o| &o.id == id) {
                        o.current = value;
                    }
                }
            }
        }
    }

    pub fn needs_you(&self) -> bool {
        self.items.iter().any(|i| matches!(i, Item::Permission { answer: None, .. }))
    }

    fn apply_update(&mut self, u: &Value) {
        let kind = u["sessionUpdate"].as_str().unwrap_or("");
        match kind {
            "agent_message_chunk" | "user_message_chunk" => {
                let Some(text) = text_of(&u["content"]) else { return };
                let msg = u["messageId"].as_str().map(str::to_string);
                let user = kind == "user_message_chunk";
                match self.items.last_mut() {
                    Some(Item::Agent { text: t, msg: m, .. }) if !user && (msg.is_none() || *m == msg) => t.push_str(text),
                    Some(Item::User { text: t, msg: m, .. }) if user && (msg.is_none() || *m == msg) => t.push_str(text),
                    _ => {
                        let md = self.md();
                        if user {
                            if self.title.is_none() {
                                let first = short_title(text);
                                if let Some(sid) = &self.session {
                                    remember_thread(&self.name, &self.cwd, sid, Some(&first));
                                }
                                self.title = Some(first);
                            }
                            self.push(Item::User { text: text.to_string(), md, msg });
                        } else {
                            self.push(Item::Agent { text: text.to_string(), md, msg });
                        }
                    }
                }
                self.stick = true;
            }
            "agent_thought_chunk" => {
                let Some(text) = text_of(&u["content"]) else { return };
                match self.items.last_mut() {
                    Some(Item::Thought { text: t, .. }) => t.push_str(text),
                    _ => {
                        let md = self.md();
                        self.push(Item::Thought { text: text.to_string(), md, open: false });
                    }
                }
            }
            "tool_call" | "tool_call_update" => {
                let id = u["toolCallId"].as_str().unwrap_or("").to_string();
                let pos = self.items.iter().position(|i| matches!(i, Item::Tool { id: tid, .. } if *tid == id));
                let idx = match pos {
                    Some(p) => p,
                    None => {
                        self.push(Item::Tool {
                            id: id.clone(),
                            title: String::new(),
                            kind: "other".into(),
                            status: "pending".into(),
                            locations: Vec::new(),
                            diffs: Vec::new(),
                            output: String::new(),
                            input: String::new(),
                            open: false,
                        });
                        self.items.len() - 1
                    }
                };
                if let Item::Tool { title, kind, status, locations, diffs, output, input, .. } = &mut self.items[idx] {
                    if !u["rawInput"].is_null() && u.get("rawInput").is_some() {
                        *input = input_summary(&u["rawInput"]);
                    }
                    if let Some(t) = u["title"].as_str() {
                        *title = t.to_string();
                    }
                    if let Some(k) = u["kind"].as_str() {
                        *kind = k.to_string();
                    }
                    if let Some(s) = u["status"].as_str() {
                        *status = s.to_string();
                    }
                    if let Some(locs) = u["locations"].as_array() {
                        *locations = locs
                            .iter()
                            .filter_map(|l| Some((PathBuf::from(l["path"].as_str()?), l["line"].as_u64().map(|n| n as usize))))
                            .collect();
                    }
                    if let Some(content) = u["content"].as_array() {
                        diffs.clear();
                        output.clear();
                        for c in content {
                            match c["type"].as_str() {
                                Some("diff") => {
                                    if let (Some(p), Some(new)) = (c["path"].as_str(), c["newText"].as_str()) {
                                        diffs.push((PathBuf::from(p), c["oldText"].as_str().map(str::to_string), new.to_string()));
                                    }
                                }
                                Some("content") => {
                                    if let Some(t) = text_of(&c["content"]) {
                                        output.push_str(t);
                                    }
                                }
                                _ => {}
                            }
                        }
                        if output.len() > 4000 {
                            let cut = output.char_indices().nth(4000).map(|(i, _)| i).unwrap_or(output.len());
                            output.truncate(cut);
                        }
                    }
                }
            }
            "config_option_update" => {
                self.config = parse_config(&u["configOptions"]);
            }
            "session_info_update" => {
                if let Some(t) = u["title"].as_str() {
                    self.title = Some(t.to_string());
                    if let Some(sid) = &self.session {
                        remember_thread(&self.name, &self.cwd, sid, Some(t));
                    }
                }
            }
            "current_mode_update" => {
                self.mode = u["currentModeId"].as_str().map(str::to_string);
            }
            "available_commands_update" => {
                self.commands = u["availableCommands"]
                    .as_array()
                    .map(|a| a.iter().map(|c| (c["name"].as_str().unwrap_or("").to_string(), c["description"].as_str().unwrap_or("").to_string())).collect())
                    .unwrap_or_default();
            }
            "usage_update" => {
                let cost = match &u["cost"] {
                    Value::Number(n) => n.as_f64().map(|c| format!("${c:.2}")),
                    Value::Object(o) => o.get("amount").and_then(|a| a.as_f64()).map(|a| {
                        let cur = o.get("currency").and_then(|c| c.as_str()).unwrap_or("USD");
                        if cur == "USD" { format!("${a:.2}") } else { format!("{a:.2} {cur}") }
                    }),
                    _ => None,
                };
                if let (Some(used), Some(size)) = (u["used"].as_u64(), u["size"].as_u64()) {
                    self.usage = Some((used, size, cost));
                }
                if let Some(a) = u["cost"]["amount"].as_f64().or_else(|| u["cost"].as_f64()) {
                    self.cost_amount = Some(a);
                }
            }
            "plan" => {
                let entries: Vec<(String, String)> = u["entries"]
                    .as_array()
                    .map(|a| a.iter().map(|e| (e["content"].as_str().unwrap_or("").to_string(), e["status"].as_str().unwrap_or("pending").to_string())).collect())
                    .unwrap_or_default();
                match self.items.iter_mut().rev().find_map(|i| if let Item::Plan(p) = i { Some(p) } else { None }) {
                    Some(p) => *p = entries,
                    None => self.push(Item::Plan(entries)),
                }
            }
            _ => {}
        }
    }
}

impl App {
    /// Toggle the agent page; the first time, start the default agent.
    pub(super) fn open_agent(&mut self) {
        if self.agent.is_none() {
            let (name, cmd) = self.settings.agents.first().cloned().unwrap_or_else(|| ("claude".into(), String::new()));
            self.start_agent(name, cmd, Resume::Last);
        }
        if let Some(page) = &mut self.agent {
            page.include_sel = true;
        }
        self.close_terminal();
        self.agent_open = true;
        self.focus = Focus::Agent;
        self.picker = None;
        self.git = None;
        self.close_bar();
        self.menu = None;
        self.rail_open = false;
    }

    /// Keep the visible thread running in the background (empty ones go).
    fn agent_to_background(&mut self) {
        if let Some(page) = self.agent.take() {
            if !page.items.iter().all(|i| matches!(i, Item::Notice { .. })) || page.state == State::Working {
                self.agent_bg.push(page);
            }
        }
    }

    /// Bring background thread `j` to the front (the visible one goes back).
    fn agent_bring_forward(&mut self, j: usize) {
        if j < self.agent_bg.len() {
            let page = self.agent_bg.remove(j);
            self.agent_to_background();
            self.agent = Some(page);
        }
    }

    pub(super) fn toggle_agent(&mut self) {
        if self.agent_open {
            self.close_agent();
        } else {
            self.open_agent();
        }
    }

    pub(super) fn close_agent(&mut self) {
        self.agent_open = false;
        if self.focus == Focus::Agent {
            self.focus = Focus::Editor;
        }
    }

    /// Where the agent works: the repository, else the open folder, else
    /// the current file's folder.
    fn agent_cwd(&self) -> PathBuf {
        let p = self.doc().path.clone();
        p.as_deref()
            .and_then(git::find_repo)
            .or_else(|| self.folder.as_ref().map(|f| f.root.clone()))
            .or_else(|| p.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)))
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("C:\\"))
    }

    pub(super) fn start_agent(&mut self, name: String, cmd: String, resume: Resume) {
        let cwd = self.agent_cwd();
        // Resuming a thread that is already open: show that one instead of
        // starting a second copy of it.
        let want = match &resume {
            Resume::Last => last_thread(&name, &cwd),
            Resume::Id(id) => Some(id.clone()),
            Resume::Fresh => None,
        };
        if let Some(sid) = want {
            if self.agent.as_ref().is_some_and(|p| p.name == name && p.session.as_deref() == Some(sid.as_str())) {
                return;
            }
            if let Some(j) = self.agent_bg.iter().position(|p| p.name == name && p.session.as_deref() == Some(sid.as_str())) {
                return self.agent_bring_forward(j);
            }
        }
        self.agent_gen += 1;
        let gen = self.agent_gen;
        let mut page = AgentPage {
            name: name.clone(),
            cmd: cmd.clone(),
            gen,
            conn: None,
            state: State::Starting,
            session: None,
            cwd: cwd.clone(),
            pending: HashMap::new(),
            items: Vec::new(),
            input: TextArea::new("Ask anything, @ to mention a file, / for commands"),
            popup: None,
            history: self.agent.as_ref().map(|a| a.history.clone()).unwrap_or_default(),
            hist: None,
            files: None,
            commands: Vec::new(),
            started: std::time::Instant::now(),
            turns: 0,
            usage: None,
            modes: Vec::new(),
            mode: None,
            models: Vec::new(),
            model: None,
            menu: None,
            menu_scroll: 0.0,
            config: Vec::new(),
            title: None,
            resume_id: match resume {
                Resume::Last => last_thread(&name, &cwd),
                Resume::Id(id) => Some(id),
                Resume::Fresh => None,
            },
            can_list: false,
            remote_past: None,
            past_open: true,
            side_scroll: 0.0,
            side_rect: Rect::default(),
            side_h: 0.0,
            past_view: Vec::new(),
            can_load: false,
            embedded: false,
            include_sel: true,
            copied: None,
            open_groups: Default::default(),
            commands_open: false,
            turn: None,
            cost_amount: None,
            scroll: 0.0,
            stick: true,
            include_file: true,
            edits: Vec::new(),
            review: None,
            auth: Vec::new(),
            md_seq: 0,
            links: Vec::new(),
        };
        match Conn::spawn(&cmd, &cwd, gen, self.bg_tx.clone(), self.waker) {
            Ok(mut conn) => {
                let id = conn.request(
                    "initialize",
                    json!({
                        "protocolVersion": 1,
                        "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": false },
                        "clientInfo": { "name": "notepad-rs", "title": "notepad-rs", "version": env!("CARGO_PKG_VERSION") }
                    }),
                );
                page.pending.insert(id, Pend::Init);
                page.conn = Some(conn);
                page.notice(format!("Starting {} in {}", agent_title(&name), cwd.display()), false);
            }
            Err(e) => {
                page.state = State::Failed(e.clone());
                page.notice(e, true);
            }
        }
        self.agent = Some(page);
    }

    /// A message from an agent process: for the visible thread, or for
    /// one running in the background (handled as if it were visible).
    pub(super) fn agent_msg(&mut self, msg: AgentMsg) {
        let gen = match &msg {
            AgentMsg::Message(g, _) | AgentMsg::Exited(g, _) => *g,
        };
        if self.agent.as_ref().map(|a| a.gen) == Some(gen) {
            return self.agent_msg_here(msg);
        }
        if let Some(i) = self.agent_bg.iter().position(|p| p.gen == gen) {
            let bg = self.agent_bg.remove(i);
            let cur = std::mem::replace(&mut self.agent, Some(bg));
            self.agent_msg_here(msg);
            if let Some(bg) = std::mem::replace(&mut self.agent, cur) {
                self.agent_bg.insert(i, bg);
            }
        }
    }

    fn agent_msg_here(&mut self, msg: AgentMsg) {
        let Some(mut page) = self.agent.take() else { return };
        let gen = match &msg {
            AgentMsg::Message(g, _) | AgentMsg::Exited(g, _) => *g,
        };
        if gen != page.gen {
            self.agent = Some(page);
            return;
        }
        match msg {
            AgentMsg::Exited(_, err) => {
                page.conn = None;
                if !matches!(page.state, State::Failed(_)) {
                    let why = if err.trim().is_empty() { "The agent exited".to_string() } else { format!("The agent exited:\n{err}") };
                    page.state = State::Failed(why.clone());
                    page.notice(why, true);
                }
            }
            AgentMsg::Message(_, v) => {
                if let Some(method) = v["method"].as_str() {
                    let params = &v["params"];
                    match v.get("id") {
                        Some(id) if !id.is_null() => self.agent_request(&mut page, id.clone(), method, params),
                        _ => {
                            if method == "session/update" {
                                page.apply_update(&params["update"]);
                            }
                        }
                    }
                } else if let Some(id) = v["id"].as_u64() {
                    let error = v.get("error").filter(|e| !e.is_null());
                    match page.pending.remove(&id) {
                        Some(Pend::Init) => match error {
                            Some(e) => {
                                let m = e["message"].as_str().unwrap_or("initialize failed").to_string();
                                page.state = State::Failed(m.clone());
                                page.notice(m, true);
                            }
                            None => {
                                page.auth = v["result"]["authMethods"]
                                    .as_array()
                                    .map(|a| {
                                        a.iter()
                                            .map(|m| {
                                                let hint = (m["type"] == "terminal").then(|| {
                                                    let args: Vec<&str> = m["args"].as_array().map(|x| x.iter().filter_map(|s| s.as_str()).collect()).unwrap_or_default();
                                                    args.join(" ")
                                                });
                                                (m["id"].as_str().unwrap_or("").to_string(), m["name"].as_str().unwrap_or("").to_string(), hint)
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let caps = &v["result"]["agentCapabilities"];
                                page.can_load = caps["loadSession"].as_bool().unwrap_or(false);
                                page.can_list = caps["sessionCapabilities"].get("list").map(|l| !l.is_null()).unwrap_or(false);
                                page.embedded = caps["promptCapabilities"]["embeddedContext"].as_bool().unwrap_or(false);
                                // Pick the last thread back up when the agent can.
                                let last = page.resume_id.clone().filter(|_| page.can_load);
                                match (last, &mut page.conn) {
                                    (Some(sid), Some(c)) => {
                                        let cwd = page.cwd.to_string_lossy().into_owned();
                                        let rid = c.request("session/load", json!({ "sessionId": sid, "cwd": cwd, "mcpServers": [] }));
                                        page.pending.insert(rid, Pend::Load(sid));
                                    }
                                    _ => self.agent_new_session(&mut page),
                                }
                            }
                        },
                        Some(Pend::Load(sid)) => match error {
                            Some(_) => {
                                if let Some(sid) = &page.resume_id {
                                    forget_thread(sid);
                                }
                                page.notice("Couldn't reopen the last thread; starting a new one", false);
                                self.agent_new_session(&mut page);
                            }
                            None => {
                                remember_thread(&page.name, &page.cwd, &sid, None);
                                page.title = page.title.take().or_else(|| thread_title(&page.name, &page.cwd, &sid));
                                page.session = Some(sid);
                                page.read_session_extras(&v["result"]);
                                page.state = State::Ready;
                                page.notice("Reopened the thread", false);
                                self.agent_list_sessions(&mut page);
                            }
                        },
                        Some(Pend::Config) => match error {
                            Some(e) => page.notice(e["message"].as_str().unwrap_or("The agent refused that setting").to_string(), true),
                            None => {
                                if v["result"]["configOptions"].is_array() {
                                    page.config = parse_config(&v["result"]["configOptions"]);
                                }
                            }
                        },
                        Some(Pend::List) => {
                            if error.is_none() {
                                page.remote_past = Some(
                                    v["result"]["sessions"]
                                        .as_array()
                                        .map(|a| {
                                            a.iter()
                                                .map(|x| (x["sessionId"].as_str().unwrap_or("").to_string(), x["title"].as_str().unwrap_or("").to_string(), x["updatedAt"].as_str().unwrap_or("").to_string()))
                                                .collect()
                                        })
                                        .unwrap_or_default(),
                                );
                                let named: Vec<(String, String)> = page.remote_past.iter().flatten().filter(|p| !p.1.is_empty()).map(|p| (p.0.clone(), p.1.clone())).collect();
                                for p in std::iter::once(&mut page).chain(self.agent_bg.iter_mut()) {
                                    if let Some(sid) = &p.session {
                                        if let Some((_, t)) = named.iter().find(|(id, _)| id == sid) {
                                            if p.title.as_deref().map(|x| x.is_empty() || x == "New thread").unwrap_or(true) {
                                                p.title = Some(t.clone());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Some(Pend::Setting) => {
                            if let Some(e) = error {
                                page.notice(e["message"].as_str().unwrap_or("The agent refused that setting").to_string(), true);
                            }
                        }
                        Some(Pend::NewSession) => match error {
                            Some(e) if e["code"].as_i64() == Some(-32000) => {
                                page.state = State::NeedsAuth;
                                page.notice("The agent needs you to sign in. Pick a method below.", true);
                            }
                            Some(e) => {
                                let m = e["message"].as_str().unwrap_or("session/new failed").to_string();
                                page.state = State::Failed(m.clone());
                                page.notice(m, true);
                            }
                            None => {
                                page.session = v["result"]["sessionId"].as_str().map(str::to_string);
                                page.read_session_extras(&v["result"]);
                                if let Some(sid) = &page.session {
                                    remember_thread(&page.name, &page.cwd, sid, None);
                                }
                                self.agent_list_sessions(&mut page);
                                page.state = State::Ready;
                                page.notice(format!("{} is ready", agent_title(&page.name)), false);
                            }
                        },
                        Some(Pend::Auth) => match error {
                            Some(e) => page.notice(e["message"].as_str().unwrap_or("Sign-in failed").to_string(), true),
                            None => self.agent_new_session(&mut page),
                        },
                        Some(Pend::Prompt) => {
                            page.state = State::Ready;
                            if let Some((started, tools0, used0, cost0)) = page.turn.take() {
                                let tools = page.items.iter().filter(|i| matches!(i, Item::Tool { .. })).count() - tools0;
                                let tokens = match (used0, page.usage.as_ref().map(|u| u.0)) {
                                    (Some(a), Some(b)) => Some(b as i64 - a as i64),
                                    (None, Some(b)) => Some(b as i64),
                                    _ => None,
                                };
                                let cost = match (cost0, page.cost_amount) {
                                    (a, Some(b)) if b - a.unwrap_or(0.0) > 0.0005 => Some(format!("${:.3}", b - a.unwrap_or(0.0))),
                                    _ => None,
                                };
                                page.items.push(Item::Stats { secs: started.elapsed().as_secs_f32(), tools, tokens, cost });
                            }
                            match error {
                                Some(e) => page.notice(e["message"].as_str().unwrap_or("The turn failed").to_string(), true),
                                None => match v["result"]["stopReason"].as_str().unwrap_or("end_turn") {
                                    "end_turn" => {}
                                    "cancelled" => page.notice("Stopped", false),
                                    "max_tokens" => page.notice("Stopped: the reply hit its length limit", true),
                                    "max_turn_requests" => page.notice("Stopped: too many steps in one turn", true),
                                    "refusal" => page.notice("The agent declined to continue", true),
                                    other => page.notice(format!("Stopped ({other})"), false),
                                },
                            }
                        }
                        None => {}
                    }
                }
            }
        }
        self.agent = Some(page);
    }

    /// Ask for past sessions in this folder (when the agent can list them).
    fn agent_list_sessions(&mut self, page: &mut AgentPage) {
        if !page.can_list {
            return;
        }
        let cwd = page.cwd.to_string_lossy().into_owned();
        if let Some(c) = &mut page.conn {
            let id = c.request("session/list", json!({ "cwd": cwd }));
            page.pending.insert(id, Pend::List);
        }
    }

    fn agent_new_session(&mut self, page: &mut AgentPage) {
        let cwd = page.cwd.to_string_lossy().into_owned();
        if let Some(c) = &mut page.conn {
            let id = c.request("session/new", json!({ "cwd": cwd, "mcpServers": [] }));
            page.pending.insert(id, Pend::NewSession);
        }
    }

    /// Requests the agent makes of us (files, permissions).
    fn agent_request(&mut self, page: &mut AgentPage, id: Value, method: &str, params: &Value) {
        let Some(conn) = page.conn.as_ref() else { return };
        match method {
            "fs/read_text_file" => {
                let path = PathBuf::from(params["path"].as_str().unwrap_or(""));
                // Open documents answer with their unsaved text.
                let text = match self.docs.iter().find(|d| d.path.as_deref().map(|p| same_file(p, &path)).unwrap_or(false)) {
                    Some(d) => Ok(d.editor.buffer.rope.to_string()),
                    None => std::fs::read(&path).map(|b| crate::text::encoding::decode(b).0).map_err(|e| e.to_string()),
                };
                match text {
                    Ok(text) => {
                        let line = params["line"].as_u64().map(|n| n.max(1) as usize);
                        let limit = params["limit"].as_u64().map(|n| n as usize);
                        let content = if line.is_some() || limit.is_some() {
                            let skip = line.unwrap_or(1) - 1;
                            let lines: Vec<&str> = text.split_inclusive('\n').skip(skip).take(limit.unwrap_or(usize::MAX)).collect();
                            lines.concat()
                        } else {
                            text
                        };
                        conn.respond(&id, json!({ "content": content }));
                    }
                    Err(e) => conn.respond_error(&id, -32002, &format!("{}: {e}", path.display())),
                }
            }
            "fs/write_text_file" => {
                let path = PathBuf::from(params["path"].as_str().unwrap_or(""));
                let content = params["content"].as_str().unwrap_or("").to_string();
                match self.agent_write(&path, &content) {
                    Ok(before) => {
                        self.tree_git_stale = true;
                        match page.edits.iter_mut().find(|e| same_file(&e.path, &path)) {
                            Some(e) => {
                                e.after = content;
                                e.decided = None;
                            }
                            None => page.edits.push(Edit { path, before, after: content, decided: None }),
                        }
                        conn.respond(&id, json!({}));
                    }
                    Err(e) => conn.respond_error(&id, -32603, &e),
                }
            }
            "session/request_permission" => {
                let tc = &params["toolCall"];
                let mut title = tc["title"].as_str().unwrap_or("").to_string();
                if title.is_empty() {
                    // Fall back to the tool call we already know.
                    let tid = tc["toolCallId"].as_str().unwrap_or("");
                    title = page
                        .items
                        .iter()
                        .find_map(|i| if let Item::Tool { id, title, .. } = i { (id == tid).then(|| title.clone()) } else { None })
                        .unwrap_or_else(|| "this action".into());
                }
                if tc.get("toolCallId").is_some() {
                    page.apply_update(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": tc["toolCallId"], "title": tc["title"], "kind": tc["kind"], "content": tc["content"], "locations": tc["locations"] }));
                }
                let options = params["options"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|o| (o["optionId"].as_str().unwrap_or("").to_string(), o["name"].as_str().unwrap_or("").to_string(), o["kind"].as_str().unwrap_or("").to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                page.push(Item::Permission { rpc: id, title, options, answer: None });
            }
            _ => conn.respond_error(&id, -32601, &format!("Method not found: {method}")),
        }
    }

    /// Write for the agent: open documents get one undoable edit and are
    /// saved (their encoding / line endings kept); others are written
    /// directly. Returns the previous text (None for a new file).
    fn agent_write(&mut self, path: &Path, content: &str) -> Result<Option<String>, String> {
        if let Some(i) = self.docs.iter().position(|d| d.path.as_deref().map(|p| same_file(p, path)).unwrap_or(false)) {
            let d = &mut self.docs[i];
            let before = d.editor.buffer.rope.to_string();
            let len = d.editor.buffer.len_chars();
            let caret = d.editor.primary_sel().head.min(content.chars().count());
            d.editor.apply(vec![(0..len, content.to_string())], vec![Selection::caret(caret)], EditKind::Other);
            d.save_to(path).map_err(|e| e.to_string())?;
            return Ok(Some(before));
        }
        let (before, enc, eol) = match std::fs::read(path) {
            Ok(bytes) => {
                let (t, e, l) = crate::text::encoding::decode(bytes);
                (Some(t), e, l)
            }
            Err(_) => (None, crate::text::encoding::Encoding::Utf8, crate::text::encoding::Eol::platform()),
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(path, crate::text::encoding::encode(content, enc, eol)).map_err(|e| e.to_string())?;
        if let Some(tree) = &mut self.folder {
            tree.refresh();
        }
        Ok(before)
    }

    fn agent_send(&mut self) {
        let Some(mut page) = self.agent.take() else { return };
        let text = page.input.text();
        if text.trim().is_empty() {
            self.agent = Some(page);
            return;
        }
        if page.state != State::Ready {
            page.notice(
                match page.state {
                    State::Working => "Still working on the last message (Esc to stop)",
                    State::Starting => "Still starting…",
                    _ => "The agent isn't ready",
                },
                true,
            );
            self.agent = Some(page);
            return;
        }
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        let mut attached: Vec<PathBuf> = mentions(&text, &page.cwd).into_iter().map(|(_, p)| p).collect();
        if page.include_file {
            if let Some(p) = self.doc().path.clone() {
                attached.push(p);
            }
        }
        attached.dedup();
        if page.include_sel {
            if let Some((path, a, b, sel)) = self.selection_ctx() {
                let name = path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "untitled".into());
                if page.embedded {
                    let uri = path.as_ref().map(|p| format!("{}#L{a}-{b}", acp::file_uri(p))).unwrap_or_else(|| format!("untitled:{name}#L{a}-{b}"));
                    blocks.push(json!({ "type": "resource", "resource": { "uri": uri, "text": sel, "mimeType": "text/plain" } }));
                } else {
                    blocks.push(json!({ "type": "text", "text": format!("Selected in {name}, lines {a}-{b}:\n```\n{sel}\n```") }));
                }
            }
        }
        for p in &attached {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            blocks.push(json!({ "type": "resource_link", "uri": acp::file_uri(p), "name": name }));
        }
        if let (Some(c), Some(sid)) = (&mut page.conn, page.session.clone()) {
            let id = c.request("session/prompt", json!({ "sessionId": sid, "prompt": blocks }));
            page.pending.insert(id, Pend::Prompt);
            let md = page.md();
            if page.history.last() != Some(&text) {
                page.history.push(text.clone());
            }
            page.hist = None;
            if page.title.is_none() {
                let first = short_title(&text);
                page.title = Some(first.clone());
                if let Some(sid) = page.session.clone() {
                    remember_thread(&page.name, &page.cwd, &sid, Some(&first));
                }
            }
            page.push(Item::User { text, md, msg: None });
            page.state = State::Working;
            page.turns += 1;
            let tools = page.items.iter().filter(|i| matches!(i, Item::Tool { .. })).count();
            page.turn = Some((std::time::Instant::now(), tools, page.usage.as_ref().map(|u| u.0), page.cost_amount));
            page.popup = None;
            page.input.set("");
        }
        self.agent = Some(page);
    }

    fn agent_stop(&mut self) {
        let Some(page) = &mut self.agent else { return };
        if page.state == State::Working {
            if let (Some(c), Some(sid)) = (&page.conn, &page.session) {
                c.notify("session/cancel", json!({ "sessionId": sid }));
            }
            page.answer_pending_permissions();
        }
    }

    pub(super) fn agent_key(&mut self, host: &mut Host, k: VIRTUAL_KEY, mods: Mods) -> bool {
        let hwnd = self.hwnd;
        let Some(page) = &mut self.agent else { return false };
        if page.review.is_some() {
            if k == VK_ESCAPE {
                page.review = None;
            }
            return true;
        }
        if page.menu.is_some() && k == VK_ESCAPE {
            page.menu = None;
            return true;
        }
        // Shift+Tab: next mode (Claude Code's plan / accept-edits cycle).
        if k == VK_TAB && mods.shift && page.popup.is_none() {
            if let Some(pk) = pickers(page).into_iter().find(|p| p.is_mode) {
                let i = pk.current.as_ref().and_then(|c| pk.options.iter().position(|o| &o.0 == c)).map(|i| (i + 1) % pk.options.len().max(1)).unwrap_or(0);
                if let Some((value, _)) = pk.options.get(i).cloned() {
                    page.pick(&pk.kind, value);
                }
                return true;
            }
        }
        // Completion list first.
        if let Some(pop) = &mut page.popup {
            let n = pop.items.len();
            match k {
                VK_UP => {
                    pop.sel = pop.sel.saturating_sub(1);
                    return true;
                }
                VK_DOWN => {
                    pop.sel = (pop.sel + 1).min(n.saturating_sub(1));
                    return true;
                }
                VK_RETURN | VK_TAB if n > 0 => {
                    let i = pop.sel;
                    self.agent_accept(i);
                    self.bump_caret(host);
                    return true;
                }
                VK_ESCAPE => {
                    page.popup = None;
                    return true;
                }
                _ => {}
            }
        }
        match k {
            VK_RETURN if mods.shift => page.input.insert("\n"),
            VK_RETURN => {
                self.agent_send();
                self.bump_caret(host);
                return true;
            }
            VK_ESCAPE if page.state == State::Working => {
                self.agent_stop();
                return true;
            }
            VK_ESCAPE => {
                self.close_agent();
                return true;
            }
            _ => match page.input.key(hwnd, k.0, mods) {
                // Up / Down past the edges: earlier prompts.
                InputKey::Ignored if matches!(k, VK_UP | VK_DOWN) && (page.input.is_empty() || page.hist.is_some()) => {
                    let n = page.history.len();
                    if n > 0 {
                        page.hist = match (k, page.hist) {
                            (VK_UP, None) => Some(n - 1),
                            (VK_UP, Some(h)) => Some(h.saturating_sub(1)),
                            (_, Some(h)) if h + 1 < n => Some(h + 1),
                            _ => None,
                        };
                        let text = page.hist.map(|h| page.history[h].clone()).unwrap_or_default();
                        page.input.set(&text);
                    }
                }
                InputKey::Ignored if !matches!(k, VK_UP | VK_DOWN) => return false,
                _ => {}
            },
        }
        self.agent_refresh_popup();
        self.bump_caret(host);
        true
    }

    pub(super) fn agent_char(&mut self, c: char) {
        if let Some(page) = &mut self.agent {
            page.input.char(c);
            page.hist = None;
        }
        self.agent_refresh_popup();
    }

    /// Open / update / close the completion list for the word at the caret.
    pub(super) fn agent_refresh_popup(&mut self) {
        let open: Vec<PathBuf> = self.docs.iter().filter_map(|d| d.path.clone()).collect();
        let Some(page) = &mut self.agent else { return };
        let (start, tok) = page.input.token_before_cursor();
        if let Some(q) = tok.strip_prefix('@') {
            let cwd = page.cwd.clone();
            let rel = |p: &Path| p.strip_prefix(&cwd).ok().map(|r| r.to_string_lossy().replace('\\', "/"));
            let mut items: Vec<(String, String, String)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            // Open files first.
            for p in &open {
                if let Some(r) = rel(p) {
                    if (q.is_empty() || fuzzy_score(q, &r).is_some()) && seen.insert(r.clone()) {
                        items.push((r.clone(), format!("@{r} "), "open".into()));
                    }
                }
            }
            let files = page.files.get_or_insert_with(|| FolderTree::new(cwd.clone()));
            let rows = files.filter(if q.is_empty() { "." } else { q }).map(|r| r.to_vec());
            let loading = rows.is_none();
            for row in rows.unwrap_or_default() {
                if items.len() >= 9 {
                    break;
                }
                if let Some(r) = rel(&row.path) {
                    if seen.insert(r.clone()) {
                        items.push((r.clone(), format!("@{r} "), String::new()));
                    }
                }
            }
            items.truncate(9);
            let sel = page.popup.as_ref().filter(|p| p.kind == PopKind::Mention && p.start == start).map(|p| p.sel).unwrap_or(0);
            page.popup = Some(Popup { kind: PopKind::Mention, start, sel: sel.min(items.len().saturating_sub(1)), items, loading });
        } else if start == 0 && tok.starts_with('/') && !page.commands.is_empty() {
            let q = &tok[1..];
            let mut scored: Vec<(i32, usize)> =
                page.commands.iter().enumerate().filter_map(|(i, (n, _))| if q.is_empty() { Some((0, i)) } else { fuzzy_score(q, n).map(|s| (s, i)) }).collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            let items: Vec<(String, String, String)> =
                scored.into_iter().take(9).map(|(_, i)| (format!("/{}", page.commands[i].0), format!("/{} ", page.commands[i].0), page.commands[i].1.clone())).collect();
            let sel = page.popup.as_ref().filter(|p| p.kind == PopKind::Command).map(|p| p.sel).unwrap_or(0);
            page.popup = if items.is_empty() { None } else { Some(Popup { kind: PopKind::Command, start, sel: sel.min(items.len() - 1), items, loading: false }) };
        } else {
            page.popup = None;
        }
    }

    /// While the mention index builds, keep polling it.
    pub(super) fn agent_popup_loading(&self) -> bool {
        self.agent.as_ref().and_then(|a| a.popup.as_ref()).map(|p| p.loading).unwrap_or(false)
    }

    fn agent_accept(&mut self, i: usize) {
        let Some(page) = &mut self.agent else { return };
        let Some(pop) = page.popup.take() else { return };
        if let Some((_, insert, _)) = pop.items.get(i) {
            page.input.replace_before_cursor(pop.start, insert);
        }
    }

    pub(super) fn agent_wheel(&mut self, mx: f32, my: f32, dy: f32) {
        let Some(page) = &mut self.agent else { return };
        if page.menu.is_some() {
            page.menu_scroll = (page.menu_scroll - dy * 3.0 * 28.0).max(0.0);
            return;
        }
        if page.side_rect.contains(mx, my) {
            let max = (page.side_h - page.side_rect.h).max(0.0);
            page.side_scroll = (page.side_scroll - dy * 60.0).clamp(0.0, max);
            return;
        }
        match &mut page.review {
            Some(r) => r.scroll = (r.scroll - dy * 3.0 * self.gfx.line_h).max(0.0),
            None => {
                page.scroll = (page.scroll - dy * 60.0).max(0.0);
                page.stick = false;
            }
        }
    }

    pub(super) fn agent_click(&mut self, host: &mut Host, target: Target, x: f32, y: f32, clicks: u32, shift: bool) {
        let hwnd = self.hwnd;
        // List sizes belong to the panel, not the thread: they survive switching.
        match target {
            Target::AgentPastMore => return self.agent_past_limit += 20,
            Target::AgentThreadsMore => return self.agent_threads_all = !self.agent_threads_all,
            _ => {}
        }
        let Some(page) = &mut self.agent else { return };
        if !matches!(target, Target::AgentPicker(_) | Target::AgentMenuItem(_)) {
            page.menu = None;
        }
        match target {
            Target::AgentInput => {
                page.input.click(x, y, shift, clicks);
                page.popup = None;
            }
            Target::AgentPopup(i) => self.agent_accept(i),
            Target::AgentCopy(k) => {
                let text = match page.items.get(k) {
                    Some(Item::User { text, .. } | Item::Agent { text, .. } | Item::Thought { text, .. }) => Some(text.clone()),
                    _ => None,
                };
                if let Some(text) = text {
                    crate::platform::clipboard::set(hwnd, &text);
                    page.copied = Some((k, usize::MAX));
                }
            }
            Target::AgentCopyCode(k, j) => {
                if let Some(Item::Agent { md, .. }) = page.items.get(k) {
                    if let Some((_, _, code)) = md.cache.as_ref().and_then(|c| c.code_blocks().into_iter().nth(j)) {
                        crate::platform::clipboard::set(hwnd, &code);
                        page.copied = Some((k, j));
                    }
                }
            }
            Target::AgentToggle(k) => match page.items.get_mut(k) {
                Some(Item::Tool { open, .. } | Item::Thought { open, .. }) => *open = !*open,
                _ => {}
            },
            Target::AgentPicker(i) => page.menu = if page.menu == Some(i) { None } else { Some(i) },
            Target::AgentMenuItem(j) => {
                if let Some(pk) = page.menu.take().and_then(|i| pickers(page).into_iter().nth(i)) {
                    if let Some((value, _)) = pk.options.get(j).cloned() {
                        page.pick(&pk.kind, value);
                    }
                }
            }
            Target::AgentThread(i) => {
                if i < self.agent_bg.len() {
                    let bg = self.agent_bg.remove(i);
                    if let Some(cur) = self.agent.replace(bg) {
                        self.agent_bg.insert(i, cur);
                    }
                }
            }
            Target::AgentPastDelete(i) => {
                if let Some(sid) = page.past_view.get(i).cloned() {
                    delete_thread(&sid);
                }
            }
            Target::AgentThreadDelete(i) => {
                let sid = if i == usize::MAX { page.session.clone() } else { self.agent_bg.get(i).and_then(|p| p.session.clone()) };
                if let Some(sid) = sid {
                    delete_thread(&sid);
                }
                return self.agent_click(host, Target::AgentThreadClose(i), x, y, clicks, shift);
            }
            Target::AgentThreadClose(i) => {
                if i == usize::MAX {
                    // Closing the visible thread shows the next one.
                    self.agent = if self.agent_bg.is_empty() { None } else { Some(self.agent_bg.remove(0)) };
                    if self.agent.is_none() {
                        self.close_agent();
                    }
                } else if i < self.agent_bg.len() {
                    self.agent_bg.remove(i);
                }
            }
            Target::AgentPast(i) => {
                if let Some(sid) = page.past_view.get(i).cloned() {
                    let (name, cmd) = (page.name.clone(), page.cmd.clone());
                    // The name it was listed under carries over.
                    let title = page.remote_past.iter().flatten().find(|p| p.0 == sid).map(|p| p.1.clone()).filter(|t| !t.is_empty());
                    self.agent_to_background();
                    self.start_agent(name, cmd, Resume::Id(sid));
                    if let (Some(t), Some(p)) = (title, self.agent.as_mut()) {
                        p.title = Some(t);
                    }
                }
            }
            Target::AgentPastToggle => page.past_open = !page.past_open,
            Target::AgentSelToggle => page.include_sel = !page.include_sel,
            Target::AgentGroup(start) => {
                if !page.open_groups.remove(&start) {
                    page.open_groups.insert(start);
                }
            }
            Target::AgentCommandsToggle => page.commands_open = !page.commands_open,
            Target::AgentChipRemove(i) => {
                let tokens = mentions(&page.input.text(), &page.cwd);
                if let Some((tok, _)) = tokens.get(i) {
                    page.input.remove_text(tok);
                }
            }
            Target::AgentAttach => {
                let (_, tok) = page.input.token_before_cursor();
                if !tok.is_empty() {
                    page.input.insert(" ");
                }
                page.input.insert("@");
                self.agent_refresh_popup();
            }
            Target::AgentSlash => {
                if page.input.is_empty() {
                    page.input.insert("/");
                    self.agent_refresh_popup();
                }
            }
            Target::AgentCommand(i) => {
                if let Some((name, _)) = page.commands.get(i).cloned() {
                    page.input.set(&format!("/{name} "));
                    page.popup = None;
                }
            }
            Target::AgentSend => {
                if page.state == State::Working {
                    self.agent_stop();
                } else {
                    self.agent_send();
                }
            }
            Target::AgentContext => page.include_file = !page.include_file,
            Target::AgentClose => self.close_agent(),
            Target::AgentNew => {
                let (name, cmd) = (page.name.clone(), page.cmd.clone());
                self.agent_to_background();
                self.start_agent(name, cmd, Resume::Fresh);
            }
            Target::AgentSwitch => {
                // Next configured agent, fresh thread.
                let agents = self.settings.agents.clone();
                let i = agents.iter().position(|(n, _)| *n == page.name).map(|i| (i + 1) % agents.len().max(1)).unwrap_or(0);
                if let Some((name, cmd)) = agents.get(i).cloned() {
                    // That agent already has a thread open: switch to its
                    // latest one rather than starting another.
                    match self.agent_bg.iter().rposition(|p| p.name == name) {
                        Some(j) => self.agent_bring_forward(j),
                        None => {
                            self.agent_to_background();
                            self.start_agent(name, cmd, Resume::Last);
                        }
                    }
                }
            }
            Target::AgentOption(item, k) => {
                if let Some(Item::Permission { rpc, options, answer, .. }) = page.items.get_mut(item) {
                    if answer.is_none() {
                        if let Some((oid, name, _)) = options.get(k) {
                            if let Some(c) = &page.conn {
                                c.respond(rpc, json!({ "outcome": { "outcome": "selected", "optionId": oid } }));
                            }
                            *answer = Some(name.clone());
                        }
                    }
                }
            }
            Target::AgentAuth(k) => {
                if let Some((id, _, hint)) = page.auth.get(k).cloned() {
                    match hint {
                        Some(cmd) => page.notice(format!("Sign in from a terminal: {cmd}  — then start a new thread."), false),
                        None => {
                            if let Some(c) = &mut page.conn {
                                let rid = c.request("authenticate", json!({ "methodId": id }));
                                page.pending.insert(rid, Pend::Auth);
                            }
                        }
                    }
                }
            }
            Target::AgentLink(k) => {
                if let Some(url) = page.links.get(k).cloned() {
                    if let Some(rest) = url.strip_prefix("open:") {
                        let p = PathBuf::from(rest);
                        self.close_agent();
                        self.open_target(&p);
                    } else {
                        self.close_agent();
                        self.open_link(&url);
                    }
                }
            }
            Target::AgentDiff(item, k) => {
                if let Some(Item::Tool { diffs, .. }) = page.items.get(item) {
                    if let Some((p, old, new)) = diffs.get(k) {
                        let lines = git::text_diff(old.as_deref().unwrap_or(""), new);
                        let edit = page.edits.iter().position(|e| same_file(&e.path, p));
                        page.review = Some(Review { title: p.display().to_string(), lines, scroll: 0.0, edit });
                    }
                }
            }
            Target::AgentEdit(k) => {
                if let Some(e) = page.edits.get(k) {
                    let lines = git::text_diff(e.before.as_deref().unwrap_or(""), &e.after);
                    page.review = Some(Review { title: e.path.display().to_string(), lines, scroll: 0.0, edit: Some(k) });
                }
            }
            Target::AgentKeep(k) => {
                if let Some(e) = page.edits.get_mut(k) {
                    e.decided = Some(true);
                }
                page.review = None;
            }
            Target::AgentKeepAll => {
                for e in &mut page.edits {
                    e.decided.get_or_insert(true);
                }
            }
            Target::AgentRevert(k) => {
                let Some(e) = page.edits.get(k) else { return };
                let (path, before) = (e.path.clone(), e.before.clone());
                page.review = None;
                let result = match &before {
                    Some(text) => self.agent_write(&path, text).map(|_| ()),
                    None => {
                        // It created the file: revert = remove it (closing its tab).
                        if let Some(i) = self.docs.iter().position(|d| d.path.as_deref().map(|p| same_file(p, &path)).unwrap_or(false)) {
                            self.docs[i].editor.buffer.mark_saved();
                            self.close_tab(host, i);
                        }
                        std::fs::remove_file(&path).map_err(|e| e.to_string())
                    }
                };
                let page = self.agent.as_mut().unwrap();
                match result {
                    Ok(()) => {
                        if let Some(e) = page.edits.get_mut(k) {
                            e.decided = Some(false);
                        }
                    }
                    Err(err) => page.notice(format!("Couldn't revert {}: {err}", path.display()), true),
                }
            }
            Target::AgentReviewClose => page.review = None,
            _ => {}
        }
        host.invalidate();
    }

    // ------------------------------------------------------------ paint

    pub(super) fn paint_agent(&mut self, area: Rect) {
        let Some(mut page) = self.agent.take() else { return };
        let t = self.theme.clone();
        let (focused, caret) = (self.focused && self.focus == Focus::Agent, self.caret_on);
        self.gfx.fill(Rect::new(area.x, 0.0, area.w, self.size.1), t.editor_bg);
        self.hits.push((area, Target::AgentPage));
        page.links.clear();
        let x0 = area.x + 24.0;
        let w = area.w - 48.0;
        let y = area.y + 8.0;

        // --- header: title, agent chip, state, actions
        let tw = self.gfx.measure("Agent", Font::UiStrong) + 40.0;
        let tr = Rect::new(x0, y, tw, 26.0);
        self.gfx.sketch_rect(tr, t.accent.alpha(0.6), 1.0, 91);
        self.gfx.icon(Icon::Robot, Rect::new(tr.x + 9.0, tr.y + 6.0, 14.0, 14.0), t.accent, 1.0);
        self.gfx.text("Agent", Font::UiStrong, Rect::new(tr.x + 28.0, tr.y, tw - 30.0, 26.0), t.text, Align::Left);
        let title = agent_title(&page.name);
        let aw = self.gfx.measure(&title, Font::Ui) + 36.0;
        let ar = Rect::new(tr.right() + 10.0, y, aw, 26.0);
        let hot = self.hovered(ar);
        self.gfx.fill(ar, if hot { t.hover } else { t.editor_bg });
        self.gfx.sketch_rect(ar, if hot { t.text_muted } else { t.border_strong }, 1.0, 92);
        self.gfx.text(&title, Font::Ui, Rect::new(ar.x + 10.0, ar.y, aw - 28.0, 26.0), t.text, Align::Left);
        self.gfx.icon(Icon::ChevronDown, Rect::new(ar.right() - 16.0, ar.y + 9.0, 8.0, 8.0), t.text_dim, 1.0);
        self.hits.push((ar, Target::AgentSwitch));
        let (state_label, state_color) = match &page.state {
            State::Starting => ("starting…".to_string(), t.text_dim),
            State::Ready => ("ready".to_string(), t.git_added),
            State::Working => ("working…".to_string(), t.accent),
            State::NeedsAuth => ("sign-in needed".to_string(), t.danger),
            State::Failed(_) => ("stopped".to_string(), t.danger),
        };
        let cwd_name = page.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| page.cwd.display().to_string());
        self.gfx.fill(Rect::new(ar.right() + 14.0, y + 10.0, 6.0, 6.0), state_color);
        self.gfx.text(&format!("{state_label}  ·  {cwd_name}"), Font::UiSmall, Rect::new(ar.right() + 26.0, y, 300.0, 26.0), t.text_muted, Align::Left);
        let mut rx = x0 + w;
        for (label, target, icon) in [("Close", Target::AgentClose, Icon::Close), ("New thread", Target::AgentNew, Icon::Plus)] {
            let lw = self.gfx.measure(label, Font::Ui) + 40.0;
            rx -= lw;
            let r = Rect::new(rx, y, lw, 26.0);
            let hot = self.hovered(r);
            self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, rx as u32);
            self.gfx.icon(icon, Rect::new(r.x + 9.0, r.y + 7.0, 12.0, 12.0), t.text_muted, 1.0);
            self.gfx.text(label, Font::Ui, Rect::new(r.x + 26.0, r.y, lw - 30.0, 26.0), t.text_muted, Align::Left);
            self.hits.push((r, target));
            rx -= 8.0;
        }

        // --- layout: conversation + composer on the left, session on the right
        let side_w = if w >= 900.0 { 272.0 } else { 0.0 };
        let col_w = if side_w > 0.0 { w - side_w - 20.0 } else { w };
        let open_edits: Vec<usize> = page.edits.iter().enumerate().filter(|(_, e)| e.decided.is_none()).map(|(i, _)| i).collect();
        let edits_h = if open_edits.is_empty() { 0.0 } else { 34.0 };
        let bottom = area.bottom() - 22.0;
        let ui_h = self.gfx.ui_line_h();
        let inner_w = col_w - 28.0;
        let text_h = page.input.content_height(&self.gfx, inner_w).clamp(ui_h, ui_h * 8.0);
        let chips = mentions(&page.input.text(), &page.cwd);
        let chips_h = if chips.is_empty() { 0.0 } else { 30.0 };
        let comp_h = 12.0 + chips_h + text_h + 10.0 + 38.0;
        let comp = Rect::new(x0, bottom - comp_h, col_w, comp_h);
        let body = Rect::new(x0, y + 40.0, col_w, (comp.y - edits_h - 10.0 - (y + 40.0)).max(60.0));

        // Rows: turns hang off a thin rail; tool runs fold into one line.
        let rows = agent_rows(&page);
        let gap = 8.0;
        let mut heights = Vec::with_capacity(rows.len());
        for row in &rows {
            let h = self.agent_row_height(&mut page, *row, col_w);
            heights.push(h);
        }
        let total: f32 = heights.iter().sum::<f32>() + gap * heights.len() as f32;
        let max_scroll = (total - body.h).max(0.0);
        if page.stick {
            page.scroll = max_scroll;
        }
        page.scroll = page.scroll.clamp(0.0, max_scroll);
        if page.scroll >= max_scroll - 2.0 {
            page.stick = true;
        }
        self.gfx.push_clip(Rect::new(body.x - 4.0, body.y, body.w + 8.0, body.h));
        let mut iy = body.y - page.scroll;
        for (n, row) in rows.iter().enumerate() {
            let h = heights[n];
            if iy + h + gap >= body.y && iy <= body.bottom() {
                let on = row_on_rail(&page, *row);
                let next_on = rows.get(n + 1).map(|r| row_on_rail(&page, *r)).unwrap_or(false);
                if on && next_on {
                    self.gfx.fill(Rect::new(x0 + 5.0, iy + 10.0, 1.0, h + gap), t.border_strong);
                }
                self.paint_agent_row(&mut page, *row, Rect::new(x0, iy, col_w, h));
            }
            iy += h + gap;
        }
        self.gfx.pop_clip();
        if page.items.is_empty() {
            self.gfx.text("Ask anything about this project. The agent can read and edit files here.", Font::Ui, body, t.text_dim, Align::Center);
        }
        // Auth choices.
        if page.state == State::NeedsAuth {
            let mut bx = x0;
            let by = comp.y - edits_h - 40.0;
            for (k, (_, name, _)) in page.auth.iter().enumerate() {
                let lw = self.gfx.measure(name, Font::Ui) + 24.0;
                let r = Rect::new(bx, by, lw, 28.0);
                let hot = self.hovered(r);
                self.gfx.fill(r, if hot { t.accent } else { t.accent.alpha(0.85) });
                self.gfx.text(name, Font::Ui, r, t.accent_text, Align::Center);
                self.hits.push((r, Target::AgentAuth(k)));
                bx += lw + 8.0;
            }
        }

        // --- edits awaiting a decision
        if !open_edits.is_empty() {
            let ey = comp.y - edits_h - 4.0;
            let label = format!("{} file{} changed", open_edits.len(), if open_edits.len() == 1 { "" } else { "s" });
            self.gfx.text(&label, Font::UiSmall, Rect::new(x0, ey, 110.0, 26.0), t.text_muted, Align::Left);
            let mut ex = x0 + 110.0;
            for &k in &open_edits {
                let e = &page.edits[k];
                let name = e.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let (add, del) = count_changes(e.before.as_deref().unwrap_or(""), &e.after);
                let lw = self.gfx.measure(&name, Font::UiSmall) + self.gfx.measure(&format!("+{add} −{del}"), Font::UiSmall) + 26.0;
                if ex + lw > x0 + col_w - 90.0 {
                    break;
                }
                let r = Rect::new(ex, ey + 1.0, lw, 24.0);
                let hot = self.hovered(r);
                self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
                self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, 93 + k as u32);
                let aw = self.gfx.measure(&format!("+{add}"), Font::UiSmall);
                self.gfx.text(&format!("+{add}"), Font::UiSmall, Rect::new(r.x + 8.0, r.y, aw, r.h), t.git_added, Align::Left);
                let dw = self.gfx.measure(&format!("−{del}"), Font::UiSmall);
                self.gfx.text(&format!("−{del}"), Font::UiSmall, Rect::new(r.x + 12.0 + aw, r.y, dw, r.h), t.git_deleted, Align::Left);
                self.gfx.text(&name, Font::UiSmall, Rect::new(r.x + 18.0 + aw + dw, r.y, lw, r.h), t.text, Align::Left);
                self.hits.push((r, Target::AgentEdit(k)));
                ex += lw + 6.0;
            }
            let kw = self.gfx.measure("Keep all", Font::UiSmall) + 20.0;
            let kr = Rect::new(x0 + col_w - kw, ey + 1.0, kw, 24.0);
            let hot = self.hovered(kr);
            self.gfx.sketch_rect(kr, if hot { t.text_muted } else { t.border_strong }, 1.0, 94);
            self.gfx.text("Keep all", Font::UiSmall, kr, if hot { t.text } else { t.text_muted }, Align::Center);
            self.hits.push((kr, Target::AgentKeepAll));
        }

        // --- composer
        self.gfx.fill(comp, t.editor_bg);
        self.gfx.sketch_rect(comp, if focused { t.accent.alpha(0.65) } else { t.border_strong }, 1.0, 96);
        let mut cy = comp.y + 10.0;
        if !chips.is_empty() {
            let mut cx = comp.x + 12.0;
            for (i, (_, path)) in chips.iter().enumerate() {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let lw = self.gfx.measure(&name, Font::UiSmall) + 46.0;
                if cx + lw > comp.right() - 12.0 {
                    break;
                }
                let r = Rect::new(cx, cy, lw, 22.0);
                self.gfx.fill(r, t.hover);
                self.gfx.icon(Icon::File, Rect::new(r.x + 7.0, r.y + 5.0, 12.0, 12.0), t.accent, 1.0);
                self.gfx.text(&name, Font::UiSmall, Rect::new(r.x + 24.0, r.y, lw - 44.0, r.h), t.text, Align::Left);
                let xr = Rect::new(r.right() - 20.0, r.y + 3.0, 16.0, 16.0);
                let xh = self.hovered(xr);
                if xh {
                    self.gfx.fill(xr, t.active);
                }
                self.gfx.icon(Icon::Close, xr.inset(4.0, 4.0), if xh { t.text } else { t.text_dim }, 1.0);
                self.hits.push((xr, Target::AgentChipRemove(i)));
                cx += lw + 6.0;
            }
            cy += chips_h;
        }
        let text_r = Rect::new(comp.x + 14.0, cy, inner_w, text_h);
        page.input.paint(&self.gfx, &t, text_r, focused && page.review.is_none(), caret);
        self.hits.push((Rect::new(comp.x, cy - 6.0, comp.w, text_h + 12.0), Target::AgentInput));
        // Toolbar.
        // Toolbar band: 7 px under the Send button.
        let ty = comp.bottom() - 38.0;
        let mut tx = comp.x + 10.0;
        if let Some(name) = self.doc().path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()) {
            let on = page.include_file;
            let label = format!("@{name}");
            let lw = self.gfx.measure(&label, Font::UiSmall) + 28.0;
            let r = Rect::new(tx, ty + 5.0, lw, 24.0);
            let hot = self.hovered(r);
            self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(r, if on { t.accent.alpha(0.55) } else { t.border_strong }, 1.0, 97);
            self.gfx.fill(Rect::new(r.x + 9.0, r.y + r.h / 2.0 - 3.0, 6.0, 6.0), if on { t.accent } else { t.text_dim });
            self.gfx.text(&label, Font::UiSmall, Rect::new(r.x + 20.0, r.y, lw - 22.0, r.h), if on { t.text } else { t.text_dim }, Align::Left);
            self.hits.push((r, Target::AgentContext));
            tx = r.right() + 6.0;
        }
        // Selection chip: the selected text goes with the prompt while on.
        if let Some((path, a, b, _)) = self.selection_ctx() {
            let name = path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "untitled".into());
            let label = if a == b { format!("{name}:{a}") } else { format!("{name}:{a}–{b}") };
            let on = page.include_sel;
            let lw = self.gfx.measure(&label, Font::UiSmall) + 32.0;
            let r = Rect::new(tx, ty + 5.0, lw, 24.0);
            let hot = self.hovered(r);
            self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(r, if on { t.accent.alpha(0.55) } else { t.border_strong }, 1.0, 171);
            // A tiny "selected lines" glyph.
            let ink = if on { t.accent } else { t.text_dim };
            for (i, wd) in [8.0f32, 6.0, 8.0].iter().enumerate() {
                self.gfx.fill(Rect::new(r.x + 9.0, r.y + 7.0 + i as f32 * 4.0, *wd, 2.0), ink);
            }
            self.gfx.text(&label, Font::UiSmall, Rect::new(r.x + 22.0, r.y, lw - 24.0, r.h), if on { t.text } else { t.text_dim }, Align::Left);
            self.hits.push((r, Target::AgentSelToggle));
            tx = r.right() + 6.0;
        }
        // Pickers: mode, model, effort... whatever the agent offers.
        let picks = pickers(&page);
        let mut pick_rects: Vec<Rect> = Vec::new();
        for (i, pk) in picks.iter().enumerate() {
            let lw = self.gfx.measure(&pk.label, Font::UiSmall) + 46.0;
            if tx + lw > comp.right() - 240.0 {
                break;
            }
            let r = Rect::new(tx, ty + 5.0, lw, 24.0);
            let open = page.menu == Some(i);
            let hot = self.hovered(r) || open;
            self.gfx.fill(r, if hot { t.hover } else { t.editor_bg });
            self.gfx.sketch_rect(r, if hot { t.text_muted } else { t.border_strong }, 1.0, 172 + i as u32);
            self.gfx.icon(pk.icon, Rect::new(r.x + 8.0, r.y + 6.0, 12.0, 12.0), t.text_muted, 1.0);
            self.gfx.text(&pk.label, Font::UiSmall, Rect::new(r.x + 24.0, r.y, lw - 34.0, r.h), t.text, Align::Left);
            self.gfx.icon(Icon::ChevronDown, Rect::new(r.right() - 14.0, r.y + 9.0, 7.0, 7.0), t.text_dim, 1.0);
            self.hits.push((r, Target::AgentPicker(i)));
            pick_rects.push(r);
            tx = r.right() + 6.0;
        }
        let mut buttons: Vec<(&str, Icon, Target)> = vec![("Attach", Icon::Plus, Target::AgentAttach)];
        if !page.commands.is_empty() {
            buttons.push(("Commands", Icon::Spark, Target::AgentSlash));
        }
        for (label, icon, target) in buttons {
            let lw = self.gfx.measure(label, Font::UiSmall) + 30.0;
            let r = Rect::new(tx, ty + 5.0, lw, 24.0);
            let hot = self.hovered(r);
            if hot {
                self.gfx.fill(r, t.hover);
            }
            self.gfx.icon(icon, Rect::new(r.x + 8.0, r.y + 6.0, 12.0, 12.0), if hot { t.text } else { t.text_muted }, 1.0);
            self.gfx.text(label, Font::UiSmall, Rect::new(r.x + 24.0, r.y, lw - 26.0, r.h), if hot { t.text } else { t.text_muted }, Align::Left);
            self.hits.push((r, target));
            tx = r.right() + 4.0;
        }
        let working = page.state == State::Working;
        let send_label = if working { "Stop" } else { "Send" };
        let sw = self.gfx.measure(send_label, Font::UiStrong) + 34.0;
        let sr = Rect::new(comp.right() - sw - 8.0, ty + 3.0, sw, 28.0);
        let hot = self.hovered(sr);
        let ready = page.state == State::Ready || working;
        self.gfx.fill(sr, if !ready { t.hover } else if hot { t.accent } else { t.accent.alpha(0.85) });
        self.gfx.text(send_label, Font::UiStrong, sr, if ready { t.accent_text } else { t.text_dim }, Align::Center);
        self.hits.push((sr, Target::AgentSend));
        let hint = if working { "Esc to stop" } else { "Enter to send · Shift+Enter new line · Up for history" };
        let hw = self.gfx.measure(hint, Font::UiSmall) + 8.0;
        if sr.x - hw - 8.0 > tx {
            self.gfx.text(hint, Font::UiSmall, Rect::new(sr.x - hw - 8.0, ty + 3.0, hw, 28.0), t.text_dim, Align::Right);
        }

        // --- picker dropdown (opens upward from its chip; scrolls when long)
        if let Some(i) = page.menu {
            if let (Some(pk), Some(anchor)) = (picks.get(i), pick_rects.get(i).copied()) {
                let widest = pk.options.iter().map(|(_, n)| self.gfx.measure(n, Font::Ui)).fold(0.0f32, f32::max);
                let pw = (widest + 60.0).clamp(200.0, 420.0);
                let room = (anchor.y - (y + 48.0)).max(120.0);
                let ph = (pk.options.len() as f32 * 28.0 + 12.0).min(room);
                let pr = Rect::new(anchor.x, anchor.y - ph - 6.0, pw, ph);
                let max_scroll = (pk.options.len() as f32 * 28.0 + 12.0 - ph).max(0.0);
                page.menu_scroll = page.menu_scroll.clamp(0.0, max_scroll);
                self.hits.push((pr, Target::AgentPage));
                self.gfx.fill(Rect::new(pr.x + 2.0, pr.y + 3.0, pr.w, pr.h), t.shadow);
                self.gfx.fill(pr, t.overlay_bg);
                self.gfx.sketch_rect(pr, t.border_strong, 1.0, 174);
                self.gfx.push_clip(pr.inset(1.0, 1.0));
                for (j, (value, name)) in pk.options.iter().enumerate() {
                    let r = Rect::new(pr.x + 4.0, pr.y + 6.0 + j as f32 * 28.0 - page.menu_scroll, pw - 8.0, 28.0);
                    if r.bottom() < pr.y || r.y > pr.bottom() {
                        continue;
                    }
                    let cur = pk.current.as_deref() == Some(value.as_str());
                    if self.hovered(r) {
                        self.gfx.fill(r, t.hover);
                    }
                    if cur {
                        self.gfx.fill(Rect::new(r.x + 10.0, r.y + 11.0, 6.0, 6.0), t.accent);
                    }
                    self.gfx.text(name, Font::Ui, Rect::new(r.x + 26.0, r.y, r.w - 30.0, r.h), if cur { t.text } else { t.text_muted }, Align::Left);
                    self.hits.push((r, Target::AgentMenuItem(j)));
                }
                self.gfx.pop_clip();
            }
        }

        // --- completion list above the composer
        if let Some(pop) = &page.popup {
            let rows = pop.items.len().max(1);
            let pw = (col_w - 20.0).min(560.0);
            let ph = rows as f32 * 28.0 + 12.0;
            let pr = Rect::new(comp.x + 10.0, comp.y - ph - 6.0, pw, ph);
            self.gfx.fill(Rect::new(pr.x + 2.0, pr.y + 3.0, pr.w, pr.h), t.shadow);
            self.gfx.fill(pr, t.overlay_bg);
            self.gfx.sketch_rect(pr, t.border_strong, 1.0, 98);
            if pop.items.is_empty() {
                let msg = if pop.loading { "Indexing files…" } else { "No matches" };
                self.gfx.text(msg, Font::UiSmall, Rect::new(pr.x + 14.0, pr.y + 6.0, pw - 28.0, 28.0), t.text_dim, Align::Left);
            }
            for (i, (label, _, detail)) in pop.items.iter().enumerate() {
                let r = Rect::new(pr.x + 4.0, pr.y + 6.0 + i as f32 * 28.0, pw - 8.0, 28.0);
                let sel = i == pop.sel;
                if sel {
                    self.gfx.fill(r, t.active);
                    self.gfx.fill(Rect::new(r.x, r.y + 6.0, 2.0, r.h - 12.0), t.accent);
                } else if self.hovered(r) {
                    self.gfx.fill(r, t.hover);
                }
                let icon = if pop.kind == PopKind::Mention { Icon::File } else { Icon::Spark };
                self.gfx.icon(icon, Rect::new(r.x + 10.0, r.y + 7.0, 13.0, 13.0), if sel { t.accent } else { t.text_dim }, 1.0);
                let (dir, name) = match label.rsplit_once('/') {
                    Some((d, n)) if pop.kind == PopKind::Mention => (d.to_string(), n.to_string()),
                    _ => (String::new(), label.clone()),
                };
                let nw = self.gfx.measure(&name, Font::Ui);
                self.gfx.text(&name, Font::Ui, Rect::new(r.x + 32.0, r.y, r.w - 40.0, r.h), t.text, Align::Left);
                let extra = if !dir.is_empty() { dir } else { detail.clone() };
                if !extra.is_empty() {
                    let ex = r.x + 32.0 + nw + 10.0;
                    self.gfx.text(&extra, Font::UiSmall, Rect::new(ex, r.y, (r.right() - ex - 8.0).max(0.0), r.h), t.text_dim, Align::Left);
                }
                self.hits.push((r, Target::AgentPopup(i)));
            }
        }

        // --- session panel
        if side_w > 0.0 {
            let side = Rect::new(x0 + col_w + 20.0, y + 40.0, side_w, area.bottom() - y - 50.0);
            self.paint_agent_side(&mut page, side);
        }

        // --- review overlay
        if let Some(mut rv) = page.review.take() {
            let pr = Rect::new(x0, y + 36.0, w, area.bottom() - y - 44.0);
            // The panel's own hit first: its buttons, recorded after, sit on top.
            self.hits.push((pr, Target::AgentPage));
            self.gfx.fill(Rect::new(pr.x + 3.0, pr.y + 4.0, pr.w, pr.h), t.shadow);
            self.gfx.fill(pr, t.overlay_bg);
            self.gfx.sketch_rect(pr, t.border_strong, 1.0, 97);
            let head = Rect::new(pr.x + 1.0, pr.y + 1.0, pr.w - 2.0, 32.0);
            self.gfx.fill(head, t.hover);
            self.gfx.text(&rv.title, Font::UiStrong, Rect::new(head.x + 12.0, head.y, head.w - 300.0, head.h), t.text, Align::Left);
            let mut bx = head.right() - 8.0;
            let mut buttons = vec![("Close", Target::AgentReviewClose)];
            if let Some(k) = rv.edit {
                if page.edits.get(k).map(|e| e.decided.is_none()).unwrap_or(false) {
                    buttons.push(("Revert", Target::AgentRevert(k)));
                    buttons.push(("Keep", Target::AgentKeep(k)));
                }
            }
            for (label, target) in buttons {
                let lw = self.gfx.measure(label, Font::UiSmall) + 24.0;
                bx -= lw;
                let r = Rect::new(bx, head.y + 5.0, lw, 22.0);
                let hot = self.hovered(r);
                let primary = label == "Keep";
                self.gfx.fill(r, if primary { if hot { t.accent } else { t.accent.alpha(0.85) } } else if hot { t.active } else { t.overlay_bg });
                if !primary {
                    self.gfx.sketch_rect(r, t.border_strong, 1.0, bx as u32);
                }
                self.gfx.text(label, Font::UiSmall, r, if primary { t.accent_text } else { t.text_muted }, Align::Center);
                self.hits.push((r, target));
                bx -= 8.0;
            }
            let body = Rect::new(pr.x + 1.0, head.bottom(), pr.w - 2.0, pr.h - 34.0);
            self.paint_diff_lines(&rv.lines, body, &mut rv.scroll);
            page.review = Some(rv);
        }
        self.agent = Some(page);
    }

    /// The session panel: what the agent is doing and has done.
    fn paint_agent_side(&mut self, page: &mut AgentPage, r: Rect) {
        let t = self.theme.clone();
        self.gfx.fill(r, t.rail_bg);
        self.gfx.sketch_rect(r, t.border, 1.0, 160);
        page.side_rect = r;
        page.side_scroll = page.side_scroll.clamp(0.0, (page.side_h - r.h).max(0.0));
        let hits_from = self.hits.len();
        self.gfx.push_clip(r.inset(1.0, 1.0));
        let x = r.x + 16.0;
        let w = r.w - 32.0;
        let top = r.y + 12.0 - page.side_scroll;
        let mut y = top;
        let section = |this: &mut App, label: &str, y: &mut f32| {
            this.gfx.text(label, Font::UiSmall, Rect::new(x, *y, w, 20.0), t.text_dim, Align::Left);
            *y += 22.0;
        };
        let line = |this: &mut App, text: &str, color: Color, y: &mut f32| {
            this.gfx.text(text, Font::Ui, Rect::new(x, *y, w, 22.0), color, Align::Left);
            *y += 22.0;
        };
        // Threads: this one, the ones running in the background, then past ones.
        section(self, "THREADS", &mut y);
        let mut open_ids: Vec<String> = page.session.iter().cloned().collect();
        let mut threads: Vec<(usize, String, String, Color, bool)> = Vec::new();
        let dot = |p: &AgentPage| -> Color {
            if p.needs_you() {
                t.accent
            } else {
                match &p.state {
                    State::Working => t.accent,
                    State::Failed(_) | State::NeedsAuth => t.danger,
                    State::Ready => t.git_added,
                    State::Starting => t.text_dim,
                }
            }
        };
        threads.push((usize::MAX, page.title.clone().unwrap_or_else(|| "New thread".into()), agent_title(&page.name), dot(page), page.state == State::Working));
        for (i, bg) in self.agent_bg.iter().enumerate() {
            open_ids.extend(bg.session.iter().cloned());
            threads.push((i, bg.title.clone().unwrap_or_else(|| "New thread".into()), agent_title(&bg.name), dot(bg), bg.state == State::Working));
        }
        const OPEN_SHOWN: usize = 5;
        let hidden = if self.agent_threads_all { 0 } else { threads.len().saturating_sub(OPEN_SHOWN) };
        let total_threads = threads.len();
        // Keep the current thread and the busy ones visible when collapsed.
        if hidden > 0 {
            threads.sort_by_key(|th| (th.0 != usize::MAX, !th.4, th.3 != t.accent));
            threads.truncate(OPEN_SHOWN);
        }
        for (i, title, agent, color, working) in threads {
            let row = Rect::new(r.x + 6.0, y, r.w - 12.0, 24.0);
            let current = i == usize::MAX;
            let hot = self.hovered(row);
            if current {
                self.gfx.fill(row, t.active);
                self.gfx.fill(Rect::new(row.x, row.y + 6.0, 2.0, row.h - 12.0), t.accent);
            } else if hot {
                self.gfx.fill(row, t.hover);
            }
            let on = !working || self.caret_on;
            self.gfx.fill(Rect::new(x, y + 9.0, 6.0, 6.0), if on { color } else { color.alpha(0.35) });
            let aw = self.gfx.measure(&agent, Font::UiSmall) + 8.0;
            self.gfx.text(&title, Font::Ui, Rect::new(x + 14.0, y, w - 14.0 - aw - 22.0, 24.0), if current { t.text } else { t.text_muted }, Align::Left);
            if hot {
                let xr = Rect::new(row.right() - 22.0, row.y + 4.0, 16.0, 16.0);
                let dr = Rect::new(xr.x - 20.0, xr.y, 16.0, 16.0);
                let (xh, dh) = (self.hovered(xr), self.hovered(dr));
                if xh {
                    self.gfx.fill(xr, t.hover);
                }
                if dh {
                    self.gfx.fill(dr, t.hover);
                }
                self.gfx.icon(Icon::Close, xr.inset(4.0, 4.0), if xh { t.text } else { t.text_dim }, 1.0);
                self.gfx.icon(Icon::Trash, dr.inset(2.0, 2.0), if dh { t.danger } else { t.text_dim }, 1.0);
                if !current {
                    self.hits.push((row, Target::AgentThread(i)));
                }
                self.hits.push((xr, Target::AgentThreadClose(i)));
                self.hits.push((dr, Target::AgentThreadDelete(i)));
            } else {
                self.gfx.text(&agent, Font::UiSmall, Rect::new(x + w - aw, y, aw, 24.0), t.text_dim, Align::Right);
                if !current {
                    self.hits.push((row, Target::AgentThread(i)));
                }
            }
            y += 24.0;
        }
        if hidden > 0 || (self.agent_threads_all && total_threads > OPEN_SHOWN) {
            let label = if hidden > 0 { format!("{hidden} more") } else { "Show fewer".to_string() };
            more_row(self, &label, Target::AgentThreadsMore, x, w, r, &mut y);
        }
        y += 8.0;
        // Past threads: the agent's own list when it has one, else ours.
        let past: Vec<(String, String, String)> = match &page.remote_past {
            Some(list) => list.iter().map(|(id, title, when)| (id.clone(), title.clone(), when.chars().take(10).collect())).collect(),
            None => past_threads(&page.name, &page.cwd).into_iter().map(|(id, title, when)| (id, title, ago(when))).collect(),
        };
        let deleted = deleted_threads();
        let past: Vec<(String, String, String)> = past.into_iter().filter(|p| !open_ids.contains(&p.0) && !deleted.contains(&p.0)).collect();
        page.past_view.clear();
        if !past.is_empty() {
            let head = Rect::new(r.x + 6.0, y - 2.0, r.w - 12.0, 22.0);
            let hot = self.hovered(head);
            if hot {
                self.gfx.fill(head, t.hover);
            }
            self.gfx.text(&format!("PAST  {}", past.len()), Font::UiSmall, Rect::new(x, y - 2.0, w - 20.0, 22.0), if hot { t.text_muted } else { t.text_dim }, Align::Left);
            self.gfx.icon(if page.past_open { Icon::ChevronDown } else { Icon::ChevronRight }, Rect::new(x + w - 10.0, y + 5.0, 8.0, 8.0), t.text_dim, 1.0);
            self.hits.push((head, Target::AgentPastToggle));
            y += 24.0;
            if page.past_open {
                for (k, (id, title, when)) in past.iter().take(self.agent_past_limit).enumerate() {
                    let row = Rect::new(r.x + 6.0, y, r.w - 12.0, 22.0);
                    let hot = self.hovered(row);
                    if hot {
                        self.gfx.fill(row, t.hover);
                    }
                    let ww = self.gfx.measure(when, Font::UiSmall) + 6.0;
                    let title = if title.is_empty() { "Untitled thread" } else { title.as_str() };
                    self.gfx.text(title, Font::UiSmall, Rect::new(x, y, w - ww - 6.0, 22.0), if hot { t.text } else { t.text_muted }, Align::Left);
                    page.past_view.push(id.clone());
                    self.hits.push((row, Target::AgentPast(k)));
                    // Delete replaces the date while hovered.
                    let dr = Rect::new(row.right() - 22.0, row.y + 3.0, 16.0, 16.0);
                    self.hits.push((dr, Target::AgentPastDelete(k)));
                    if hot {
                        let dh = self.hovered(dr);
                        if dh {
                            self.gfx.fill(dr, t.hover);
                        }
                        self.gfx.icon(Icon::Trash, dr.inset(2.0, 2.0), if dh { t.danger } else { t.text_dim }, 1.0);
                    } else {
                        self.gfx.text(when, Font::UiSmall, Rect::new(x + w - ww, y, ww, 22.0), t.text_dim, Align::Right);
                    }
                    y += 22.0;
                }
                if past.len() > self.agent_past_limit {
                    let n = (past.len() - self.agent_past_limit).min(20);
                    more_row(self, &format!("Show {n} more  ·  {} in all", past.len()), Target::AgentPastMore, x, w, r, &mut y);
                }
            }
            y += 10.0;
        }
        // Session.
        section(self, "SESSION", &mut y);
        line(self, &agent_title(&page.name), t.text, &mut y);
        let (label, color) = match &page.state {
            State::Starting => ("Starting", t.text_dim),
            State::Ready => ("Ready", t.git_added),
            State::Working => ("Working", t.accent),
            State::NeedsAuth => ("Sign-in needed", t.danger),
            State::Failed(_) => ("Stopped", t.danger),
        };
        self.gfx.fill(Rect::new(x, y + 8.0, 6.0, 6.0), color);
        self.gfx.text(label, Font::Ui, Rect::new(x + 14.0, y, w - 14.0, 22.0), t.text_muted, Align::Left);
        y += 22.0;
        let secs = page.started.elapsed().as_secs();
        let age = if secs < 60 { format!("{secs}s") } else if secs < 3600 { format!("{}m", secs / 60) } else { format!("{}h {}m", secs / 3600, secs % 3600 / 60) };
        let folder = page.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| page.cwd.display().to_string());
        line(self, &format!("{folder}  ·  {age}"), t.text_muted, &mut y);
        y += 10.0;

        // Activity.
        section(self, "ACTIVITY", &mut y);
        let mut kinds: Vec<(String, usize)> = Vec::new();
        let (mut tools, mut failed) = (0usize, 0usize);
        for item in &page.items {
            if let Item::Tool { kind, status, .. } = item {
                tools += 1;
                if status == "failed" {
                    failed += 1;
                }
                match kinds.iter_mut().find(|(k, _)| k == kind) {
                    Some(e) => e.1 += 1,
                    None => kinds.push((kind.clone(), 1)),
                }
            }
        }
        line(self, &format!("{} turn{}  ·  {tools} tool call{}", page.turns, if page.turns == 1 { "" } else { "s" }, if tools == 1 { "" } else { "s" }), t.text, &mut y);
        if !kinds.is_empty() {
            kinds.sort_by(|a, b| b.1.cmp(&a.1));
            let s: Vec<String> = kinds.iter().take(4).map(|(k, n)| format!("{k} {n}")).collect();
            line(self, &s.join("  ·  "), t.text_muted, &mut y);
        }
        if failed > 0 {
            line(self, &format!("{failed} failed"), t.danger, &mut y);
        }
        y += 10.0;

        // Context window (when the agent reports it).
        if let Some((used, size, cost)) = &page.usage {
            section(self, "CONTEXT", &mut y);
            let frac = if *size > 0 { (*used as f32 / *size as f32).clamp(0.0, 1.0) } else { 0.0 };
            let bar = Rect::new(x, y + 4.0, w, 6.0);
            self.gfx.fill(bar, t.hover);
            self.gfx.fill(Rect::new(bar.x, bar.y, (bar.w * frac).max(6.0), bar.h), if frac > 0.85 { t.danger } else { t.accent });
            y += 16.0;
            let mut text = format!("{} of {} tokens", short(*used), short(*size));
            if let Some(c) = cost {
                text.push_str(&format!("  ·  {c}"));
            }
            line(self, &text, t.text_muted, &mut y);
            y += 10.0;
        }

        // Plan progress.
        if let Some(entries) = page.items.iter().rev().find_map(|i| if let Item::Plan(p) = i { Some(p.clone()) } else { None }) {
            section(self, "PLAN", &mut y);
            let done = entries.iter().filter(|e| e.1 == "completed").count();
            let frac = if entries.is_empty() { 0.0 } else { done as f32 / entries.len() as f32 };
            let bar = Rect::new(x, y + 4.0, w, 6.0);
            self.gfx.fill(bar, t.hover);
            self.gfx.fill(Rect::new(bar.x, bar.y, (bar.w * frac).max(6.0), bar.h), t.git_added);
            y += 16.0;
            line(self, &format!("{done} of {} done", entries.len()), t.text_muted, &mut y);
            if let Some((now, _)) = entries.iter().find(|e| e.1 == "in_progress") {
                line(self, now, t.text, &mut y);
            }
            y += 10.0;
        }

        // Files the agent wrote.
        if !page.edits.is_empty() {
            section(self, "FILES CHANGED", &mut y);
            for (k, e) in page.edits.iter().enumerate() {
                if false {
                    break;
                }
                let row = Rect::new(r.x + 6.0, y, r.w - 12.0, 24.0);
                if self.hovered(row) {
                    self.gfx.fill(row, t.hover);
                }
                let (add, del) = count_changes(e.before.as_deref().unwrap_or(""), &e.after);
                let name = e.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let (mark, mc) = match e.decided {
                    Some(true) => ("kept", t.text_dim),
                    Some(false) => ("reverted", t.text_dim),
                    None => ("review", t.accent),
                };
                self.gfx.text(&name, Font::Ui, Rect::new(x, y, w - 120.0, 24.0), if e.decided == Some(false) { t.text_dim } else { t.text }, Align::Left);
                self.gfx.text(&format!("+{add} −{del}"), Font::UiSmall, Rect::new(x + w - 118.0, y, 60.0, 24.0), t.text_muted, Align::Right);
                self.gfx.text(mark, Font::UiSmall, Rect::new(x + w - 52.0, y, 52.0, 24.0), mc, Align::Right);
                self.hits.push((row, Target::AgentEdit(k)));
                y += 24.0;
            }
            y += 10.0;
        }

        // Slash commands, folded by default (agents can list dozens).
        if !page.commands.is_empty() {
            let head = Rect::new(r.x + 6.0, y - 2.0, r.w - 12.0, 22.0);
            let hot = self.hovered(head);
            if hot {
                self.gfx.fill(head, t.hover);
            }
            self.gfx.text(&format!("COMMANDS  {}", page.commands.len()), Font::UiSmall, Rect::new(x, y - 2.0, w - 20.0, 22.0), if hot { t.text_muted } else { t.text_dim }, Align::Left);
            self.gfx.icon(if page.commands_open { Icon::ChevronDown } else { Icon::ChevronRight }, Rect::new(x + w - 10.0, y + 5.0, 8.0, 8.0), t.text_dim, 1.0);
            self.hits.push((head, Target::AgentCommandsToggle));
            y += 24.0;
            if page.commands_open {
                for (i, (name, desc)) in page.commands.iter().enumerate() {
                    if false {
                        break;
                    }
                    let row = Rect::new(r.x + 6.0, y, r.w - 12.0, 22.0);
                    if self.hovered(row) {
                        self.gfx.fill(row, t.hover);
                    }
                    let label = format!("/{name}");
                    let nw = self.gfx.measure(&label, Font::UiSmall);
                    self.gfx.text(&label, Font::UiSmall, Rect::new(x, y, nw + 4.0, 22.0), t.accent, Align::Left);
                    self.gfx.text(desc, Font::UiSmall, Rect::new(x + nw + 10.0, y, (w - nw - 10.0).max(0.0), 22.0), t.text_dim, Align::Left);
                    self.hits.push((row, Target::AgentCommand(i)));
                    y += 22.0;
                }
            }
        }
        // Scroll: remember the height, clip hits to the panel, thin bar.
        page.side_h = y - top + 16.0;
        self.gfx.pop_clip();
        let clip = r.inset(1.0, 1.0);
        let mut k = hits_from;
        while k < self.hits.len() {
            let h = self.hits[k].0;
            let (x0, y0) = (h.x.max(clip.x), h.y.max(clip.y));
            let (x1, y1) = (h.right().min(clip.right()), h.bottom().min(clip.bottom()));
            if x1 <= x0 || y1 <= y0 {
                self.hits.remove(k);
            } else {
                self.hits[k].0 = Rect::new(x0, y0, x1 - x0, y1 - y0);
                k += 1;
            }
        }
        if page.side_h > r.h {
            let track = r.h - 16.0;
            let bh = (track * r.h / page.side_h).max(24.0);
            let by = r.y + 8.0 + (track - bh) * (page.side_scroll / (page.side_h - r.h)).clamp(0.0, 1.0);
            self.gfx.fill(Rect::new(r.right() - 5.0, by, 2.0, bh), t.text_dim.alpha(0.5));
        }
    }

    fn agent_row_height(&mut self, page: &mut AgentPage, row: Row, col_w: f32) -> f32 {
        let lh = self.gfx.line_h;
        let iw = col_w - 20.0;
        let cwd = page.cwd.clone();
        match row {
            Row::Label | Row::Typing => 20.0,
            Row::Group(..) => 24.0,
            Row::Item(k) => match &mut page.items[k] {
                Item::User { text, md, .. } => ensure_md(&self.gfx, &self.theme, md, text, col_w - 32.0, &cwd) + 38.0,
                Item::Agent { text, md, .. } => ensure_md(&self.gfx, &self.theme, md, text, iw, &cwd),
                Item::Thought { text, md, open } => {
                    if *open {
                        ensure_md(&self.gfx, &self.theme, md, text, iw - 20.0, &cwd) + 28.0
                    } else {
                        22.0
                    }
                }
                Item::Tool { output, input, open, .. } => {
                    let mut h = 24.0;
                    if *open {
                        if !input.is_empty() {
                            h += lh * input.lines().take(12).count() as f32 + 12.0;
                        }
                        if !output.is_empty() {
                            h += lh * output.lines().take(30).count() as f32 + 12.0;
                        }
                    }
                    h
                }
                Item::Plan(entries) => 34.0 + entries.len() as f32 * 22.0,
                Item::Permission { .. } => 76.0,
                Item::Notice { text, .. } => 20.0 * text.lines().count().max(1) as f32,
                Item::Stats { .. } => 20.0,
            },
        }
    }

    /// A square icon button for copying (turns into a check once used).
    fn copy_btn(&mut self, at: Rect, copied: bool, target: Target) {
        let t = self.theme.clone();
        let hot = self.hovered(at);
        self.gfx.fill(at, if hot { t.active } else { t.overlay_bg });
        self.gfx.sketch_rect(at, if hot { t.text_muted } else { t.border_strong }, 1.0, 170);
        let (icon, ink) = if copied { (Icon::Check, t.git_added) } else { (Icon::Copy, if hot { t.text } else { t.text_muted }) };
        self.gfx.icon(icon, at.inset(5.0, 5.0), ink, 1.0);
        self.hits.push((at, target));
    }

    /// The small node on the turn rail.
    fn rail_node(&mut self, x: f32, y: f32, color: Color, filled: bool) {
        let r = Rect::new(x + 2.0, y, 7.0, 7.0);
        self.gfx.fill(r, self.theme.editor_bg);
        if filled {
            self.gfx.fill(r, color);
        } else {
            self.gfx.sketch_rect(r, color, 1.0, 177);
        }
    }

    fn paint_agent_row(&mut self, page: &mut AgentPage, row: Row, r: Rect) {
        let t = self.theme.clone();
        let lh = self.gfx.line_h;
        let ix = r.x + 20.0;
        let iw = r.w - 20.0;
        let mut new_links: Vec<(Rect, String)> = Vec::new();
        match row {
            Row::Label => {
                self.rail_node(r.x, r.y + 6.0, t.accent, true);
                self.gfx.text(&agent_title(&page.name).to_uppercase(), Font::UiSmall, Rect::new(ix, r.y, iw, 20.0), t.text_dim, Align::Left);
            }
            Row::Typing => {
                // Three squares breathing while the agent works.
                let phase = if self.caret_on { 0 } else { 1 };
                for i in 0..3 {
                    let on = (i + phase) % 2 == 0;
                    self.gfx.fill(Rect::new(ix + i as f32 * 10.0, r.y + 7.0, 6.0, 6.0), if on { t.accent } else { t.accent.alpha(0.3) });
                }
            }
            Row::Group(start, count) => {
                let items: Vec<(&str, &str, &str)> = page.items[start..start + count]
                    .iter()
                    .filter_map(|i| if let Item::Tool { kind, status, title, .. } = i { Some((kind.as_str(), status.as_str(), title.as_str())) } else { None })
                    .collect();
                let running = items.iter().find(|i| i.1 == "in_progress" || i.1 == "pending").map(|i| i.2.to_string());
                let failed = items.iter().filter(|i| i.1 == "failed").count();
                let open = page.open_groups.contains(&start);
                let hot = self.hovered(r);
                if hot {
                    self.gfx.fill(Rect::new(ix - 6.0, r.y, iw + 6.0, r.h), t.hover);
                }
                if running.is_some() {
                    self.rail_node(r.x, r.y + 8.0, t.accent, self.caret_on);
                } else if failed > 0 {
                    self.gfx.icon(Icon::Close, Rect::new(r.x - 1.0, r.y + 6.0, 12.0, 12.0), t.danger, 1.0);
                } else {
                    self.gfx.icon(Icon::Check, Rect::new(r.x - 1.0, r.y + 6.0, 12.0, 12.0), t.git_added, 1.0);
                }
                let kinds: Vec<&str> = items.iter().map(|i| i.0).collect();
                let mut label = summarize_kinds(&kinds);
                if failed > 0 {
                    label.push_str(&format!(" · {failed} failed"));
                }
                self.gfx.icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, Rect::new(ix, r.y + 8.0, 8.0, 8.0), t.text_dim, 1.0);
                let lw = self.gfx.measure(&label, Font::UiSmall);
                self.gfx.text(&label, Font::UiSmall, Rect::new(ix + 16.0, r.y, iw - 16.0, r.h), if hot { t.text } else { t.text_muted }, Align::Left);
                if let Some(now) = running {
                    let x = ix + 16.0 + lw + 12.0;
                    self.gfx.text(&now, Font::UiSmall, Rect::new(x, r.y, (r.right() - x).max(0.0), r.h), t.accent, Align::Left);
                }
                self.hits.push((r, Target::AgentGroup(start)));
            }
            Row::Item(k) => {
                let hovered = self.hovered(r);
                let copied = |j: usize| page.copied == Some((k, j));
                match &page.items[k] {
                    Item::User { md, .. } => {
                        self.gfx.fill(r, t.accent.alpha(0.05));
                        self.gfx.sketch_rect(r, t.accent.alpha(0.35), 1.0, 100 + k as u32);
                        self.gfx.fill(Rect::new(r.x + 12.0, r.y + 12.0, 5.0, 5.0), t.accent);
                        self.gfx.text("YOU", Font::UiSmall, Rect::new(r.x + 24.0, r.y + 4.0, 100.0, 20.0), t.text_dim, Align::Left);
                        if let Some(c) = &md.cache {
                            new_links.extend(c.paint(&self.gfx, &t, Rect::new(r.x + 16.0 - 28.0, r.y + 26.0 - 20.0, r.w - 32.0 + 56.0, r.h - 26.0 + 20.0), 0.0));
                        }
                        if hovered {
                            let was = copied(usize::MAX);
                            self.copy_btn(Rect::new(r.right() - 28.0, r.y + 4.0, 22.0, 22.0), was, Target::AgentCopy(k));
                        }
                    }
                    Item::Agent { md, .. } => {
                        self.rail_node(r.x, r.y + 7.0, t.text_muted, false);
                        let blocks = md.cache.as_ref().map(|c| c.code_blocks()).unwrap_or_default();
                        if let Some(c) = &md.cache {
                            new_links.extend(c.paint(&self.gfx, &t, Rect::new(ix - 28.0, r.y - 20.0, iw + 56.0, r.h + 20.0), 0.0));
                        }
                        let mut in_block = false;
                        for (j, (top, h, _)) in blocks.iter().enumerate() {
                            let block = Rect::new(ix, r.y + top - 4.0, iw, h + 4.0);
                            if self.hovered(block) {
                                in_block = true;
                                let was = copied(j);
                                self.copy_btn(Rect::new(block.right() - 28.0, block.y + 5.0, 22.0, 22.0), was, Target::AgentCopyCode(k, j));
                            }
                        }
                        if hovered && !in_block {
                            let was = copied(usize::MAX);
                            self.copy_btn(Rect::new(r.right() - 24.0, r.y - 2.0, 22.0, 22.0), was, Target::AgentCopy(k));
                        }
                    }
                    Item::Thought { text, md, open } => {
                        self.rail_node(r.x, r.y + 7.0, t.text_dim, false);
                        let head = Rect::new(ix - 6.0, r.y, iw + 6.0, 22.0);
                        let hot = self.hovered(head);
                        if hot {
                            self.gfx.fill(head, t.hover);
                        }
                        self.hits.push((head, Target::AgentToggle(k)));
                        self.gfx.icon(if *open { Icon::ChevronDown } else { Icon::ChevronRight }, Rect::new(ix, r.y + 7.0, 8.0, 8.0), t.text_dim, 1.0);
                        self.gfx.icon(Icon::Spark, Rect::new(ix + 14.0, r.y + 5.0, 12.0, 12.0), t.text_dim, 1.0);
                        if *open {
                            self.gfx.text("Thinking", Font::UiSmall, Rect::new(ix + 32.0, r.y, iw - 32.0, 22.0), t.text_dim, Align::Left);
                            if let Some(c) = &md.cache {
                                self.gfx.fill(Rect::new(ix + 4.0, r.y + 26.0, 1.0, r.h - 28.0), t.border_strong);
                                self.gfx.push_fade(0.65, 0.0, 0.0);
                                c.paint(&self.gfx, &t, Rect::new(ix + 20.0 - 28.0, r.y + 28.0 - 20.0, iw - 20.0 + 56.0, r.h - 28.0 + 20.0), 0.0);
                                self.gfx.pop_fade();
                            }
                        } else {
                            let first: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(180).collect();
                            self.gfx.text(&format!("Thinking  {first}"), Font::UiSmall, Rect::new(ix + 32.0, r.y, iw - 32.0, 22.0), if hot { t.text_muted } else { t.text_dim }, Align::Left);
                        }
                    }
                    Item::Tool { title, kind, status, locations, diffs, output, input, open, .. } => {
                        let expandable = !input.is_empty() || !output.is_empty();
                        let head = Rect::new(ix - 6.0, r.y, iw + 6.0, 24.0);
                        let hot = self.hovered(head);
                        if hot {
                            self.gfx.fill(head, t.hover);
                        }
                        if expandable {
                            self.hits.push((head, Target::AgentToggle(k)));
                        }
                        match status.as_str() {
                            "completed" => self.gfx.icon(Icon::Check, Rect::new(r.x - 1.0, r.y + 6.0, 12.0, 12.0), t.git_added, 1.0),
                            "failed" => self.gfx.icon(Icon::Close, Rect::new(r.x - 1.0, r.y + 6.0, 12.0, 12.0), t.danger, 1.0),
                            "in_progress" => self.rail_node(r.x, r.y + 8.0, t.accent, self.caret_on),
                            _ => self.rail_node(r.x, r.y + 8.0, t.text_dim, false),
                        }
                        self.gfx.icon(kind_icon(kind), Rect::new(ix, r.y + 6.0, 12.0, 12.0), t.text_dim, 1.0);
                        // Chips on the right: diffs, then the first location.
                        let mut rx = r.right() - if expandable { 18.0 } else { 4.0 };
                        let mut chips: Vec<(String, Option<Target>, Option<String>)> = Vec::new();
                        for (j, (p, old, new)) in diffs.iter().enumerate() {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let (add, del) = count_changes(old.as_deref().unwrap_or(""), new);
                            chips.push((format!("+{add} −{del} {name}"), Some(Target::AgentDiff(k, j)), None));
                        }
                        if let Some((p, line)) = locations.first() {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let (label, link) = match line {
                                Some(l) => (format!("{name}:{l}"), format!("open:{}:{l}", p.display())),
                                None => (name, format!("open:{}", p.display())),
                            };
                            chips.push((label, None, Some(link)));
                        }
                        for (j, (label, target, link)) in chips.iter().enumerate().rev() {
                            let lw = self.gfx.measure(label, Font::UiSmall) + 14.0;
                            if rx - lw < ix + 140.0 {
                                break;
                            }
                            rx -= lw;
                            let cr = Rect::new(rx, r.y + 3.0, lw, 18.0);
                            let ch = self.hovered(cr);
                            self.gfx.fill(cr, if ch { t.active } else { t.editor_bg });
                            self.gfx.sketch_rect(cr, if ch { t.text_muted } else { t.border_strong }, 1.0, 120 + j as u32 + k as u32);
                            self.gfx.text(label, Font::UiSmall, cr, if ch { t.text } else { t.text_dim }, Align::Center);
                            match (target, link) {
                                (Some(tg), _) => self.hits.push((cr, *tg)),
                                (None, Some(l)) => new_links.push((cr, l.clone())),
                                _ => {}
                            }
                            rx -= 6.0;
                        }
                        let title = if title.is_empty() { kind.clone() } else { title.replace('\n', " ") };
                        let ink = if status == "failed" { t.danger } else if hot { t.text } else { t.text_muted };
                        self.gfx.text(&title, Font::Ui, Rect::new(ix + 20.0, r.y, (rx - ix - 26.0).max(40.0), 24.0), ink, Align::Left);
                        if expandable {
                            self.gfx.icon(if *open { Icon::ChevronDown } else { Icon::ChevronRight }, Rect::new(r.right() - 12.0, r.y + 8.0, 8.0, 8.0), t.text_dim, 1.0);
                        }
                        if *open {
                            let mut oy = r.y + 26.0;
                            for (text, max, ink) in [(input, 12usize, t.text_muted), (output, 30, if status == "failed" { t.danger } else { t.text_dim })] {
                                if text.is_empty() {
                                    continue;
                                }
                                let n = text.lines().take(max).count();
                                let bx = Rect::new(ix + 20.0, oy, iw - 20.0, n as f32 * lh + 8.0);
                                self.gfx.fill(bx, t.hover);
                                self.gfx.sketch_rect(bx, t.border, 1.0, 180 + k as u32);
                                for (j, l) in text.lines().take(max).enumerate() {
                                    self.gfx.text(&l.replace('\t', "    "), Font::Mono, Rect::new(bx.x + 10.0, bx.y + 4.0 + j as f32 * lh, bx.w - 20.0, lh), ink, Align::Left);
                                }
                                oy += bx.h + 4.0;
                            }
                        }
                    }
                    Item::Plan(entries) => {
                        self.rail_node(r.x, r.y + 12.0, t.text_muted, false);
                        let bx = Rect::new(ix, r.y, iw.min(520.0), r.h);
                        self.gfx.sketch_rect(bx, t.border_strong, 1.0, 190 + k as u32);
                        let done = entries.iter().filter(|e| e.1 == "completed").count();
                        self.gfx.text(&format!("PLAN  {done}/{}", entries.len()), Font::UiSmall, Rect::new(bx.x + 12.0, bx.y + 4.0, 200.0, 22.0), t.text_dim, Align::Left);
                        for (j, (text, status)) in entries.iter().enumerate() {
                            let yy = bx.y + 28.0 + j as f32 * 22.0;
                            match status.as_str() {
                                "completed" => self.gfx.icon(Icon::Check, Rect::new(bx.x + 12.0, yy + 5.0, 12.0, 12.0), t.git_added, 1.0),
                                "in_progress" => self.gfx.fill(Rect::new(bx.x + 14.0, yy + 8.0, 7.0, 7.0), t.accent),
                                _ => self.gfx.sketch_rect(Rect::new(bx.x + 14.0, yy + 8.0, 7.0, 7.0), t.text_dim, 1.0, 200 + j as u32),
                            }
                            let ink = match status.as_str() {
                                "completed" => t.text_dim,
                                "in_progress" => t.text,
                                _ => t.text_muted,
                            };
                            self.gfx.text(text, Font::Ui, Rect::new(bx.x + 32.0, yy, bx.w - 44.0, 22.0), ink, Align::Left);
                        }
                    }
                    Item::Permission { title, options, answer, .. } => {
                        self.rail_node(r.x, r.y + 12.0, t.accent, answer.is_none());
                        let card = Rect::new(ix, r.y, iw, r.h);
                        self.gfx.fill(card, t.overlay_bg);
                        self.gfx.sketch_rect(card, if answer.is_none() { t.accent.alpha(0.7) } else { t.border_strong }, 1.0, 140 + k as u32);
                        self.gfx.icon(Icon::Eye, Rect::new(card.x + 12.0, card.y + 10.0, 13.0, 13.0), if answer.is_none() { t.accent } else { t.text_dim }, 1.0);
                        self.gfx.text(&format!("Allow {title}?"), Font::UiStrong, Rect::new(card.x + 32.0, card.y + 4.0, card.w - 44.0, 26.0), t.text, Align::Left);
                        match answer {
                            Some(a) => {
                                self.gfx.text(&format!("Answered: {a}"), Font::UiSmall, Rect::new(card.x + 32.0, card.y + 38.0, card.w - 44.0, 26.0), t.text_dim, Align::Left);
                            }
                            None => {
                                let mut bx = card.x + 32.0;
                                for (j, (_, name, kind)) in options.iter().enumerate() {
                                    let lw = self.gfx.measure(name, Font::UiSmall) + 24.0;
                                    let br = Rect::new(bx, card.y + 38.0, lw, 26.0);
                                    let hot = self.hovered(br);
                                    if kind.starts_with("allow") {
                                        self.gfx.fill(br, if hot { t.accent } else { t.accent.alpha(0.85) });
                                        self.gfx.text(name, Font::UiSmall, br, t.accent_text, Align::Center);
                                    } else {
                                        self.gfx.fill(br, if hot { t.active } else { t.overlay_bg });
                                        self.gfx.sketch_rect(br, t.border_strong, 1.0, 150 + j as u32);
                                        self.gfx.text(name, Font::UiSmall, br, t.text_muted, Align::Center);
                                    }
                                    self.hits.push((br, Target::AgentOption(k, j)));
                                    bx += lw + 8.0;
                                }
                            }
                        }
                    }
                    Item::Notice { text, error } => {
                        let ink = if *error { t.danger } else { t.text_dim };
                        for (j, l) in text.lines().enumerate() {
                            let yy = r.y + j as f32 * 20.0;
                            if j == 0 {
                                self.gfx.fill(Rect::new(r.x + 3.0, yy + 8.0, 4.0, 4.0), ink);
                            }
                            self.gfx.text(l, Font::UiSmall, Rect::new(ix, yy, iw, 20.0), ink, Align::Left);
                        }
                    }
                    Item::Stats { secs, tools, tokens, cost } => {
                        self.gfx.icon(Icon::Clock, Rect::new(ix, r.y + 4.0, 12.0, 12.0), t.text_dim, 1.0);
                        let mut parts = vec![secs_label(*secs)];
                        if *tools > 0 {
                            parts.push(format!("{tools} tool call{}", if *tools == 1 { "" } else { "s" }));
                        }
                        if let Some(n) = tokens {
                            if *n != 0 {
                                parts.push(format!("{}{} context", if *n > 0 { "+" } else { "−" }, short(n.unsigned_abs())));
                            }
                        }
                        if let Some(c) = cost {
                            parts.push(c.clone());
                        }
                        self.gfx.text(&parts.join("  ·  "), Font::UiSmall, Rect::new(ix + 18.0, r.y, iw - 18.0, 20.0), t.text_dim, Align::Left);
                    }
                }
            }
        }
        for (rect, url) in new_links {
            let idx = page.links.len();
            page.links.push(url);
            self.hits.push((rect, Target::AgentLink(idx)));
        }
    }

    /// The active document's selection: (path, first line, last line, text).
    fn selection_ctx(&self) -> Option<(Option<PathBuf>, usize, usize, String)> {
        let d = self.doc();
        if d.welcome || d.results.is_some() {
            return None;
        }
        let sel = d.editor.primary_sel();
        if sel.is_empty() {
            return None;
        }
        let r = sel.range();
        let rope = &d.editor.buffer.rope;
        let a = rope.char_to_line(r.start);
        let mut b = rope.char_to_line(r.end);
        if b > a && rope.line_to_char(b) == r.end {
            b -= 1;
        }
        Some((d.path.clone(), a + 1, b + 1, d.editor.buffer.slice_string(r)))
    }

    /// Footer chip text while the agent page is closed.
    /// Footer chip: always there (icon alone when no agent runs); accent
    /// while the page is open or a thread is working / needs you.
    pub(super) fn agent_chip(&self) -> (String, Color) {
        let open = self.agent_open;
        let idle = if open { self.theme.accent } else { self.theme.text_dim };
        let all: Vec<&AgentPage> = self.agent.iter().chain(self.agent_bg.iter()).collect();
        let Some(first) = all.first() else { return (String::new(), idle) };
        let name = agent_title(&first.name);
        let needs = all.iter().filter(|p| p.needs_you()).count();
        let working = all.iter().filter(|p| p.state == State::Working).count();
        let stopped = all.iter().filter(|p| matches!(p.state, State::Failed(_) | State::NeedsAuth)).count();
        if needs > 0 {
            (if needs == 1 { format!("{name} needs you") } else { format!("{needs} threads need you") }, self.theme.accent)
        } else if working > 0 {
            (if working == 1 { format!("{name} working") } else { format!("{working} threads working") }, self.theme.accent)
        } else if stopped == all.len() {
            (format!("{name} stopped"), self.theme.danger)
        } else if all.len() > 1 {
            (format!("{} threads", all.len()), idle)
        } else {
            (name, idle)
        }
    }
}

/// The conversation as rows: a label at the start of each agent turn, and
/// runs of 2+ tool calls folded into one summary row (unless unfolded).
fn agent_rows(page: &AgentPage) -> Vec<Row> {
    let mut rows = Vec::new();
    let n = page.items.len();
    let mut in_turn = false;
    let mut i = 0;
    while i < n {
        let agentish = matches!(page.items[i], Item::Agent { .. } | Item::Tool { .. } | Item::Thought { .. } | Item::Plan(_) | Item::Permission { .. });
        if agentish && !in_turn {
            rows.push(Row::Label);
            in_turn = true;
        }
        if matches!(page.items[i], Item::User { .. } | Item::Stats { .. }) {
            in_turn = false;
        }
        if matches!(page.items[i], Item::Tool { .. }) {
            let start = i;
            while i < n && matches!(page.items[i], Item::Tool { .. }) {
                i += 1;
            }
            let count = i - start;
            if count >= 2 {
                rows.push(Row::Group(start, count));
                if page.open_groups.contains(&start) {
                    rows.extend((start..i).map(Row::Item));
                }
            } else {
                rows.push(Row::Item(start));
            }
            continue;
        }
        rows.push(Row::Item(i));
        i += 1;
    }
    if page.state == State::Working {
        if !in_turn {
            rows.push(Row::Label);
        }
        rows.push(Row::Typing);
    }
    rows
}

/// Rows that belong to an agent turn sit on its rail.
fn row_on_rail(page: &AgentPage, row: Row) -> bool {
    match row {
        Row::Label | Row::Group(..) | Row::Typing => true,
        Row::Item(k) => !matches!(page.items[k], Item::User { .. } | Item::Notice { .. }),
    }
}

fn kind_icon(kind: &str) -> Icon {
    match kind {
        "read" => Icon::File,
        "edit" | "delete" | "move" => Icon::Pencil,
        "search" => Icon::Search,
        "execute" => Icon::Terminal,
        "fetch" => Icon::ArrowDown,
        _ => Icon::Spark,
    }
}

/// "9 reads · 2 commands · 1 search"
fn summarize_kinds(kinds: &[&str]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for k in kinds {
        match counts.iter_mut().find(|(c, _)| c == k) {
            Some(e) => e.1 += 1,
            None => counts.push((k, 1)),
        }
    }
    counts
        .iter()
        .map(|(k, n)| {
            let (one, many) = match *k {
                "read" => ("read", "reads"),
                "edit" => ("edit", "edits"),
                "execute" => ("command", "commands"),
                "search" => ("search", "searches"),
                "fetch" => ("fetch", "fetches"),
                "delete" => ("delete", "deletes"),
                "move" => ("move", "moves"),
                "think" => ("thought", "thoughts"),
                _ => ("step", "steps"),
            };
            format!("{n} {}", if *n == 1 { one } else { many })
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn secs_label(s: f32) -> String {
    if s < 60.0 { format!("{s:.1}s") } else { format!("{}m {:02}s", s as u64 / 60, s as u64 % 60) }
}

/// `@path` tokens in a prompt that name real files (relative to the
/// agent's folder, or absolute): (token as typed, path).
fn mentions(text: &str, cwd: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for word in text.split_whitespace() {
        if let Some(p) = word.strip_prefix('@') {
            let p = p.trim_end_matches([',', '.', ';', ':', ')', '?', '!']);
            let path = if Path::new(p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) };
            if path.is_file() && !out.iter().any(|(_, q)| *q == path) {
                out.push((format!("@{p}"), path));
            }
        }
    }
    out
}

/// One line describing a tool's input: the command, path or query when
/// there is one, else compact JSON.
fn input_summary(v: &Value) -> String {
    if let Some(o) = v.as_object() {
        for key in ["command", "cmd", "file_path", "path", "pattern", "query", "url", "prompt"] {
            if let Some(s) = o.get(key).and_then(|x| x.as_str()) {
                return s.to_string();
            }
        }
    }
    let mut s = serde_json::to_string_pretty(v).unwrap_or_default();
    if s.len() > 1500 {
        let cut = s.char_indices().nth(1500).map(|(i, _)| i).unwrap_or(s.len());
        s.truncate(cut);
        s.push('…');
    }
    s
}

/// Threads deleted here. Agents have no "delete session" call, so the ones
/// they list are hidden by id (their own history files are left alone).
fn deleted_path() -> PathBuf {
    super::session::app_dir().join("agent-threads-deleted.txt")
}

fn deleted_threads() -> std::collections::HashSet<String> {
    std::fs::read_to_string(deleted_path()).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

fn delete_thread(sid: &str) {
    forget_thread(sid);
    let mut ids = deleted_threads();
    if ids.insert(sid.to_string()) {
        let mut v: Vec<String> = ids.into_iter().collect();
        v.sort();
        let _ = std::fs::create_dir_all(super::session::app_dir());
        let _ = std::fs::write(deleted_path(), v.join("\n") + "\n");
    }
}

fn threads_path() -> PathBuf {
    super::session::app_dir().join("agent-threads.txt")
}

/// Thread history: (agent, folder, session id, title, unix seconds).
type ThreadRec = (String, String, String, String, u64);

fn load_threads() -> Vec<ThreadRec> {
    std::fs::read_to_string(threads_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            Some((p.next()?.to_string(), p.next()?.to_string(), p.next()?.to_string(), p.next().unwrap_or("").to_string(), p.next().and_then(|n| n.parse().ok()).unwrap_or(0)))
        })
        .collect()
}

fn save_threads(mut v: Vec<ThreadRec>) {
    v.sort_by_key(|r| r.4);
    let keep = v.len().saturating_sub(200);
    let text: String = v[keep..].iter().map(|r| format!("{}\t{}\t{}\t{}\t{}\n", r.0, r.1, r.2, r.3.replace(['\t', '\n'], " "), r.4)).collect();
    let _ = std::fs::create_dir_all(super::session::app_dir());
    let _ = std::fs::write(threads_path(), text);
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The thread last used with `agent` in `cwd`.
fn last_thread(agent: &str, cwd: &Path) -> Option<String> {
    let cwd = cwd.to_string_lossy();
    load_threads().into_iter().filter(|r| r.0 == agent && r.1 == cwd).max_by_key(|r| r.4).map(|r| r.2)
}

/// A quiet "N more" row under a collapsed list.
fn more_row(app: &mut App, label: &str, target: Target, x: f32, w: f32, r: Rect, y: &mut f32) {
    let t = app.theme.clone();
    let row = Rect::new(r.x + 6.0, *y, r.w - 12.0, 22.0);
    let hot = app.hovered(row);
    if hot {
        app.gfx.fill(row, t.hover);
    }
    let icon = if label.starts_with("Show fewer") { Icon::ChevronUp } else { Icon::ChevronDown };
    app.gfx.icon(icon, Rect::new(x, *y + 7.0, 8.0, 8.0), t.text_dim, 1.0);
    app.gfx.text(label, Font::UiSmall, Rect::new(x + 14.0, *y, w - 14.0, 22.0), if hot { t.text_muted } else { t.text_dim }, Align::Left);
    app.hits.push((row, target));
    *y += 22.0;
}

/// A thread's name from a message: its first line, squeezed, ~60 chars.
fn short_title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let squeezed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if squeezed.chars().count() > 60 {
        squeezed.chars().take(59).collect::<String>() + "…"
    } else {
        squeezed
    }
}

fn thread_title(agent: &str, cwd: &Path, sid: &str) -> Option<String> {
    let cwd = cwd.to_string_lossy();
    load_threads().into_iter().find(|r| r.0 == agent && r.1 == cwd && r.2 == sid).map(|r| r.3).filter(|t| !t.is_empty())
}

/// Record use of a thread (and its title, once known).
fn remember_thread(agent: &str, cwd: &Path, sid: &str, title: Option<&str>) {
    let cwd = cwd.to_string_lossy().into_owned();
    let mut v = load_threads();
    match v.iter_mut().find(|r| r.2 == sid) {
        Some(r) => {
            r.4 = now_secs();
            if let Some(t) = title.filter(|t| !t.is_empty()) {
                r.3 = t.to_string();
            }
        }
        None => v.push((agent.to_string(), cwd, sid.to_string(), title.unwrap_or("").to_string(), now_secs())),
    }
    save_threads(v);
}

fn forget_thread(sid: &str) {
    let v: Vec<ThreadRec> = load_threads().into_iter().filter(|r| r.2 != sid).collect();
    save_threads(v);
}

/// Past threads with `agent` in `cwd`, newest first: (id, title, time).
fn past_threads(agent: &str, cwd: &Path) -> Vec<(String, String, u64)> {
    let cwd = cwd.to_string_lossy();
    let mut v: Vec<(String, String, u64)> = load_threads().into_iter().filter(|r| r.0 == agent && r.1 == cwd).map(|r| (r.2, r.3, r.4)).collect();
    v.sort_by(|a, b| b.2.cmp(&a.2));
    v
}

fn ago(when: u64) -> String {
    let s = now_secs().saturating_sub(when);
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

fn short(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.1}k", n as f64 / 1e3),
        n => n.to_string(),
    }
}

/// Build / reuse a message's markdown layout; returns its content height.
fn ensure_md(gfx: &Gfx, theme: &Theme, md: &mut Md, text: &str, width: f32, base: &Path) -> f32 {
    let key = (text.len(), width.to_bits());
    let stale = md.cache.is_none() || md.built != key || !md.cache.as_ref().map(|c| c.valid(gfx, theme, width, md.id, text.len() as u64)).unwrap_or(false);
    if stale {
        md.cache = Some(Cache::build(gfx, theme, text, width, md.id, text.len() as u64, Some(base)));
        md.built = key;
    }
    (md.cache.as_ref().map(|c| c.total_height()).unwrap_or(40.0) - 40.0).max(18.0)
}

fn count_changes(old: &str, new: &str) -> (usize, usize) {
    let hunks = crate::text::diff::diff_lines(&crate::text::diff::lines(old), &crate::text::diff::lines(new));
    hunks.iter().fold((0, 0), |(a, d), h| (a + h.new.len(), d + h.old.len()))
}
