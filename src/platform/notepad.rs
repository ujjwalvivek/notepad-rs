//! Replace Windows Notepad: every `notepad.exe` launch (Win+R, Edit on
//! scripts, programs that start Notepad) opens notepad-rs instead.
//!
//! Windows starts the program named in a `Debugger` value under Image File
//! Execution Options in place of the original. Windows 11 keeps one filter
//! subkey there per notepad.exe location; each gets the value. Nothing in
//! System32 is touched.
//!
//! The key is machine-wide, so writing needs an administrator: the app starts
//! itself once more, elevated, with [`HELPER_ARG`]; that process only writes
//! or removes the values and exits.

use std::path::{Path, PathBuf};

use windows::core::{w, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const BASE: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\notepad.exe";
const HELPER_ARG: &str = "--redirect-notepad";

#[derive(Debug, Clone, PartialEq)]
pub enum Redirect {
    Off,
    /// Every notepad.exe opens this copy.
    Here,
    /// Another copy of notepad-rs (or only some locations open this one).
    OtherCopy(PathBuf),
    /// A different program.
    OtherApp(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    /// The administrator prompt was declined.
    Declined,
    Failed(String),
}

pub fn status() -> Redirect {
    match std::env::current_exe() {
        Ok(exe) => status_in(HKEY_LOCAL_MACHINE, BASE, &exe),
        Err(_) => Redirect::Off,
    }
}

/// Turn the redirect on or off through an elevated copy of this exe. Blocks
/// on the administrator prompt: call it off the UI thread.
pub fn set_elevated(owner: isize, on: bool) -> Outcome {
    super::dialogs::com_init();
    let Ok(exe) = std::env::current_exe() else { return Outcome::Failed("can't find this exe".into()) };
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(format!("{HELPER_ARG} {}", if on { "on" } else { "off" }));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND(owner as _),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) { Outcome::Declined } else { Outcome::Failed(e.message()) };
        }
        if info.hProcess.is_invalid() {
            return Outcome::Failed("the helper did not start".into());
        }
        let mut code = 1u32;
        WaitForSingleObject(info.hProcess, INFINITE);
        let read = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        match (read, code) {
            (Err(e), _) => Outcome::Failed(e.message()),
            (_, 0) => Outcome::Done,
            (_, c) => Outcome::Failed(windows::core::Error::from_hresult(HRESULT::from_win32(c)).message()),
        }
    }
}

/// The elevated half: `Some(exit code)` when the command line asks for it.
pub fn run_helper(args: &[String]) -> Option<i32> {
    let on = match args {
        [flag, v] if flag == HELPER_ARG && v == "on" => true,
        [flag, v] if flag == HELPER_ARG && v == "off" => false,
        _ => return None,
    };
    let result = match std::env::current_exe() {
        Ok(exe) => apply_in(HKEY_LOCAL_MACHINE, BASE, &exe, on),
        Err(_) => Err(ERROR_FILE_NOT_FOUND),
    };
    Some(result.map_or_else(|e| e.0 as i32, |_| 0))
}

fn apply_in(root: HKEY, base: &str, exe: &Path, on: bool) -> Result<(), WIN32_ERROR> {
    for key in targets(root, base) {
        let path = HSTRING::from(&key);
        if on {
            let value: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            unsafe { RegSetKeyValueW(root, &path, w!("Debugger"), REG_SZ.0, Some(value.as_ptr() as _), (value.len() * 2) as u32) }.ok_code()?;
        } else if debugger(root, &key).is_some_and(|d| is_ours(&d, exe)) {
            // Another program's redirect is not ours to remove.
            unsafe { RegDeleteKeyValueW(root, &path, w!("Debugger")) }.ok_code()?;
        }
    }
    Ok(())
}

fn status_in(root: HKEY, base: &str, exe: &Path) -> Redirect {
    let found: Vec<Option<PathBuf>> = targets(root, base).iter().map(|k| debugger(root, k)).collect();
    if found.iter().all(|d| d.as_deref().is_some_and(|d| same_path(d, exe))) {
        return Redirect::Here;
    }
    let mut set = found.into_iter().flatten();
    let Some(first) = set.next() else { return Redirect::Off };
    match std::iter::once(first.clone()).chain(set).find(|d| is_ours(d, exe)) {
        Some(d) => Redirect::OtherCopy(d),
        None => Redirect::OtherApp(first),
    }
}

/// Keys that take the value: the per-location filters, else (older Windows)
/// the notepad.exe key itself.
fn targets(root: HKEY, base: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(root, &HSTRING::from(base), None, KEY_READ, &mut key) == ERROR_SUCCESS {
            for i in 0.. {
                let mut name = [0u16; 256];
                let mut len = name.len() as u32;
                if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) != ERROR_SUCCESS {
                    break;
                }
                let sub = format!("{base}\\{}", String::from_utf16_lossy(&name[..len as usize]));
                if read_string(root, &sub, w!("FilterFullPath")).is_some_and(|p| p.to_ascii_lowercase().ends_with("notepad.exe")) {
                    out.push(sub);
                }
            }
            let _ = RegCloseKey(key);
        }
    }
    if out.is_empty() {
        out.push(base.to_string());
    }
    out
}

fn debugger(root: HKEY, key: &str) -> Option<PathBuf> {
    read_string(root, key, w!("Debugger")).and_then(|v| program_of(&v))
}

fn read_string(root: HKEY, key: &str, name: PCWSTR) -> Option<String> {
    let key = HSTRING::from(key);
    let mut bytes = 0u32;
    unsafe {
        if RegGetValueW(root, &key, name, RRF_RT_REG_SZ, None, None, Some(&mut bytes)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; bytes as usize / 2 + 1];
        bytes = (buf.len() * 2) as u32;
        if RegGetValueW(root, &key, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut bytes)) != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

/// The exe in a command line such as `"C:\x y\a.exe" -z`.
fn program_of(command: &str) -> Option<PathBuf> {
    let c = command.trim();
    let exe = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => match c.to_ascii_lowercase().find(".exe") {
            Some(i) => &c[..i + 4],
            None => c,
        },
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// This copy, or any exe with our name (releases are `notepad-rs-v1.2.3-….exe`).
fn is_ours(program: &Path, exe: &Path) -> bool {
    same_path(program, exe) || program.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("notepad-rs"))
}

trait OkCode {
    fn ok_code(self) -> Result<(), WIN32_ERROR>;
}

impl OkCode for WIN32_ERROR {
    fn ok_code(self) -> Result<(), WIN32_ERROR> {
        if self == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(self)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway key under HKCU: the real one is never touched.
    struct TestKey(String);

    impl TestKey {
        fn new(name: &str) -> TestKey {
            TestKey(format!("Software\\notepad-rs-test-{}-{name}", std::process::id()))
        }
        fn set(&self, sub: &str, name: PCWSTR, value: &str) {
            let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
            let key = HSTRING::from(format!("{}{sub}", self.0));
            let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, name, REG_SZ.0, Some(v.as_ptr() as _), (v.len() * 2) as u32) };
            assert_eq!(r, ERROR_SUCCESS);
        }
        fn status(&self, exe: &Path) -> Redirect {
            status_in(HKEY_CURRENT_USER, &self.0, exe)
        }
        fn apply(&self, exe: &Path, on: bool) {
            assert_eq!(apply_in(HKEY_CURRENT_USER, &self.0, exe, on), Ok(()));
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.0)) };
        }
    }

    #[test]
    fn redirects_every_filter_and_restores() {
        let k = TestKey::new("filters");
        k.set("\\0", w!("FilterFullPath"), r"C:\Windows\System32\notepad.exe");
        k.set("\\1", w!("FilterFullPath"), r"C:\Windows\notepad.exe");
        k.set("\\2", w!("FilterFullPath"), r"C:\Windows\other.exe");
        let here = Path::new(r"C:\Apps\My Editor\notepad-rs.exe");
        let there = Path::new(r"D:\old\notepad-rs-v1.1.2-windows-x64.exe");
        assert_eq!(k.status(here), Redirect::Off);
        k.apply(there, true);
        assert_eq!(k.status(here), Redirect::OtherCopy(there.into()));
        k.apply(here, true);
        assert_eq!(k.status(here), Redirect::Here);
        assert_eq!(debugger(HKEY_CURRENT_USER, &format!("{}\\2", k.0)), None);
        k.apply(here, false);
        assert_eq!(k.status(here), Redirect::Off);
    }

    #[test]
    fn uses_the_key_itself_without_filters() {
        let k = TestKey::new("plain");
        let here = Path::new(r"C:\Apps\notepad-rs.exe");
        assert_eq!(k.status(here), Redirect::Off);
        k.apply(here, true);
        assert_eq!(k.status(here), Redirect::Here);
        k.apply(here, false);
        assert_eq!(k.status(here), Redirect::Off);
    }

    #[test]
    fn restore_leaves_other_programs_alone() {
        let k = TestKey::new("foreign");
        k.set("", w!("Debugger"), r#""C:\Program Files\Other\other.exe" -z"#);
        let here = Path::new(r"C:\Apps\notepad-rs.exe");
        let other = Redirect::OtherApp(r"C:\Program Files\Other\other.exe".into());
        assert_eq!(k.status(here), other);
        k.apply(here, false);
        assert_eq!(k.status(here), other);
    }

    #[test]
    fn helper_only_runs_when_asked() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_helper(&args(&[])), None);
        assert_eq!(run_helper(&args(&["a.txt"])), None);
        assert_eq!(run_helper(&args(&[HELPER_ARG])), None);
        assert_eq!(run_helper(&args(&[HELPER_ARG, "maybe"])), None);
    }
}
