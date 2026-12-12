//! Agent Client Protocol (v1) transport: the agent runs as a child
//! process speaking newline-delimited JSON-RPC 2.0 on stdin / stdout.
//! A reader thread hands every message to the UI thread (Bg::Agent +
//! Waker); a writer thread owns stdin so the UI never blocks on a pipe.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::platform::window::Waker;

use super::Bg;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Messages carry the connection they came from, so a finished
/// connection's last words never land on a newer thread.
pub enum AgentMsg {
    /// One JSON-RPC message from the agent.
    Message(u64, Value),
    /// The agent process ended; last lines of its stderr.
    Exited(u64, String),
}

pub struct Conn {
    tx: Option<Sender<String>>,
    child: Child,
    next_id: u64,
}

impl Conn {
    /// Start `command` (a command line, run through cmd.exe so npm shims
    /// like `npx` / `opencode` resolve) in `cwd`.
    pub fn spawn(command: &str, cwd: &Path, gen: u64, bg: Sender<Bg>, waker: Waker) -> Result<Conn, String> {
        use std::os::windows::process::CommandExt;
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{command}\""))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Can't start `{command}`: {e}"))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        let mut stdin = child.stdin.take().ok_or("no stdin")?;

        let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        {
            let tail = tail.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                    if t.len() >= 40 {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            });
        }
        {
            let tail = tail.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    // Agents must only print protocol messages on stdout;
                    // anything else is ignored.
                    if let Ok(v) = serde_json::from_str::<Value>(line) {
                        if bg.send(Bg::Agent(AgentMsg::Message(gen, v))).is_err() {
                            return;
                        }
                        waker.wake();
                    }
                }
                let err: Vec<String> = tail.lock().map(|t| t.iter().rev().take(6).rev().cloned().collect()).unwrap_or_default();
                let _ = bg.send(Bg::Agent(AgentMsg::Exited(gen, err.join("\n"))));
                waker.wake();
            });
        }
        let (tx, rx) = channel::<String>();
        std::thread::spawn(move || {
            for msg in rx {
                if stdin.write_all(msg.as_bytes()).and_then(|_| stdin.write_all(b"\n")).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
            // Dropping stdin tells the agent we're gone.
        });
        Ok(Conn { tx: Some(tx), child, next_id: 1 })
    }

    fn send(&self, v: Value) {
        if let Some(tx) = &self.tx {
            // serde_json never emits raw newlines inside a message.
            let _ = tx.send(v.to_string());
        }
    }

    /// Send a request; returns its id.
    pub fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn respond(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    pub fn respond_error(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // Close stdin first (agents exit on EOF), then end our own process
        // tree: cmd.exe -> node / agent. Only this child's tree, by PID.
        self.tx = None;
        use std::os::windows::process::CommandExt;
        let pid = self.child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = self.child.wait();
    }
}

/// `file:///C:/x/y.rs`
pub fn file_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let enc: String = s
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '%' => "%25".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!("file:///{enc}")
}
