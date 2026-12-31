//! The few registry calls the Windows integrations need (string values only).

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;

pub type Result<T> = std::result::Result<T, WIN32_ERROR>;

fn ok(code: WIN32_ERROR) -> Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(code)
    }
}

/// Deleting something that isn't there is fine.
fn gone(code: WIN32_ERROR) -> Result<()> {
    if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        ok(code)
    }
}

/// `name` "" is the key's default value.
pub fn read(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut bytes = 0u32;
    unsafe {
        ok(RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, None, Some(&mut bytes))).ok()?;
        let mut buf = vec![0u16; bytes as usize / 2 + 1];
        bytes = (buf.len() * 2) as u32;
        ok(RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut bytes))).ok()?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

/// Creates the key when needed.
pub fn write(root: HKEY, key: &str, name: &str, value: &str) -> Result<()> {
    let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
    ok(unsafe { RegSetKeyValueW(root, &HSTRING::from(key), &HSTRING::from(name), REG_SZ.0, Some(v.as_ptr() as _), (v.len() * 2) as u32) })
}

pub fn delete_value(root: HKEY, key: &str, name: &str) -> Result<()> {
    gone(unsafe { RegDeleteKeyValueW(root, &HSTRING::from(key), &HSTRING::from(name)) })
}

pub fn delete_tree(root: HKEY, key: &str) -> Result<()> {
    gone(unsafe { RegDeleteTreeW(root, &HSTRING::from(key)) })
}

pub fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut h = HKEY::default();
    unsafe {
        if RegOpenKeyExW(root, PCWSTR(HSTRING::from(key).as_ptr()), None, KEY_READ, &mut h) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(h, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        let _ = RegCloseKey(h);
    }
    out
}

/// The exe in a command line such as `"C:\x y\a.exe" -z`.
pub fn program_of(command: &str) -> Option<PathBuf> {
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

pub fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// A throwaway key under HKCU for tests: the real ones are never touched.
#[cfg(test)]
pub struct TestKey(pub String);

#[cfg(test)]
impl TestKey {
    pub fn new(name: &str) -> TestKey {
        TestKey(format!("Software\\notepad-rs-test-{}-{name}", std::process::id()))
    }
}

#[cfg(test)]
impl Drop for TestKey {
    fn drop(&mut self) {
        let _ = delete_tree(HKEY_CURRENT_USER, &self.0);
    }
}
