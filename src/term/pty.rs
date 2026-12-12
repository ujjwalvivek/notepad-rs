//! A shell on a Windows pseudoconsole (ConPTY): keystrokes in, VT bytes out.
//!
//! Three small threads per session: one drains the output pipe (ConPTY
//! blocks if nobody reads), one writes input (a big paste must never block
//! the UI), one waits for the shell to exit.

use std::ffi::c_void;
use std::path::Path;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTUPINFOEXW,
};

pub enum PtyEvent {
    Output(Vec<u8>),
    Exit(u32),
}

pub type Sink = Arc<dyn Fn(PtyEvent) + Send + Sync>;

/// Raw handles cross threads as integers.
#[derive(Clone, Copy)]
struct H(isize);
impl H {
    fn get(self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

pub struct Pty {
    hpc: HPCON,
    /// Present until the exit waiter closes it.
    process: Arc<Mutex<Option<H>>>,
    input: Option<Sender<Vec<u8>>>,
}

impl Pty {
    /// Start `cmdline` in `cwd` on a `cols`×`rows` pseudoconsole.
    /// `env`: variables to set (or override) for the shell only.
    pub fn spawn(cmdline: &str, cwd: &Path, env: &[(String, String)], cols: u16, rows: u16, sink: Sink) -> Result<Pty, String> {
        let block = env_block(env);
        unsafe {
            let (mut in_r, mut in_w, mut out_r, mut out_w) = (HANDLE::default(), HANDLE::default(), HANDLE::default(), HANDLE::default());
            CreatePipe(&mut in_r, &mut in_w, None, 0).map_err(|e| e.message())?;
            CreatePipe(&mut out_r, &mut out_w, None, 0).map_err(|e| e.message())?;
            let size = COORD { X: cols.max(2) as i16, Y: rows.max(2) as i16 };
            let hpc = CreatePseudoConsole(size, in_r, out_w, 0).map_err(|e| e.message());
            // The pseudoconsole holds its own duplicates.
            let _ = CloseHandle(in_r);
            let _ = CloseHandle(out_w);
            let hpc = match hpc {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(in_w);
                    let _ = CloseHandle(out_r);
                    return Err(e);
                }
            };

            let mut bytes = 0usize;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut bytes);
            let mut list_buf = vec![0u8; bytes.max(64)];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(list_buf.as_mut_ptr() as *mut c_void);
            let started = InitializeProcThreadAttributeList(Some(list), 1, None, &mut bytes)
                .and_then(|_| {
                    UpdateProcThreadAttribute(
                        list,
                        0,
                        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                        Some(hpc.0 as *const c_void),
                        std::mem::size_of::<HPCON>(),
                        None,
                        None,
                    )
                })
                .and_then(|_| {
                    let mut si = STARTUPINFOEXW::default();
                    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
                    si.lpAttributeList = list;
                    let mut pi = PROCESS_INFORMATION::default();
                    let mut cmd: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
                    let dir = HSTRING::from(cwd.as_os_str());
                    CreateProcessW(
                        None,
                        Some(PWSTR(cmd.as_mut_ptr())),
                        None,
                        None,
                        false,
                        EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                        Some(block.as_ptr() as *const c_void),
                        &dir,
                        &si.StartupInfo,
                        &mut pi,
                    )
                    .map(|_| pi)
                });
            DeleteProcThreadAttributeList(list);
            let pi = match started {
                Ok(pi) => pi,
                Err(e) => {
                    ClosePseudoConsole(hpc);
                    let _ = CloseHandle(in_w);
                    let _ = CloseHandle(out_r);
                    return Err(e.message());
                }
            };
            let _ = CloseHandle(pi.hThread);
            let process = Arc::new(Mutex::new(Some(H(pi.hProcess.0 as isize))));
            let waited = H(pi.hProcess.0 as isize);
            let slot = process.clone();

            // Output reader.
            let (out, s) = (H(out_r.0 as isize), sink.clone());
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let mut n = 0u32;
                    if ReadFile(out.get(), Some(&mut buf), Some(&mut n), None).is_err() || n == 0 {
                        break;
                    }
                    s(PtyEvent::Output(buf[..n as usize].to_vec()));
                }
                let _ = CloseHandle(out.get());
            });
            // Input writer.
            let (tx, rx) = channel::<Vec<u8>>();
            let inp = H(in_w.0 as isize);
            std::thread::spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    let mut off = 0;
                    while off < bytes.len() {
                        let mut n = 0u32;
                        if WriteFile(inp.get(), Some(&bytes[off..]), Some(&mut n), None).is_err() || n == 0 {
                            break;
                        }
                        off += n as usize;
                    }
                }
                let _ = CloseHandle(inp.get());
            });
            // Exit waiter.
            std::thread::spawn(move || {
                WaitForSingleObject(waited.get(), INFINITE);
                let mut code = 0u32;
                let _ = GetExitCodeProcess(waited.get(), &mut code);
                if let Some(h) = slot.lock().unwrap().take() {
                    let _ = CloseHandle(h.get());
                }
                sink(PtyEvent::Exit(code));
            });
            Ok(Pty { hpc, process, input: Some(tx) })
        }
    }

    pub fn write(&self, bytes: &[u8]) {
        if let Some(tx) = &self.input {
            let _ = tx.send(bytes.to_vec());
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        unsafe {
            let _ = ResizePseudoConsole(self.hpc, COORD { X: cols.max(2) as i16, Y: rows.max(2) as i16 });
        }
    }
}

/// This process's environment with `extra` applied, as a sorted UTF-16
/// block (`K=V\0 ... \0\0`).
fn env_block(extra: &[(String, String)]) -> Vec<u16> {
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)))
        .collect();
    vars.extend(extra.iter().filter(|(_, v)| !v.is_empty()).cloned());
    vars.sort_by(|a, b| a.0.to_uppercase().cmp(&b.0.to_uppercase()));
    let mut out: Vec<u16> = Vec::new();
    for (k, v) in vars {
        out.extend(format!("{k}={v}").encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

impl Drop for Pty {
    fn drop(&mut self) {
        // Closing the pseudoconsole ends everything attached to it; the shell
        // is terminated too in case it lingers. The reader thread keeps
        // draining, so the close cannot stall on a full pipe.
        self.input = None;
        unsafe {
            ClosePseudoConsole(self.hpc);
            // The exit waiter closes the handle; it is valid while held here.
            if let Some(h) = *self.process.lock().unwrap() {
                let _ = TerminateProcess(h.get(), 1);
            }
        }
    }
}
