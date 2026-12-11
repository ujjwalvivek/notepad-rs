//! Single instance (Windows 11 Notepad model): the first launch owns a
//! named mutex; later launches forward their files to its window with
//! WM_COPYDATA and exit.

use std::path::PathBuf;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::window::COPYDATA_OPEN;

pub enum Role {
    Primary,
    Secondary,
}

/// `instance` isolates parallel test instances (NOTEPAD_INSTANCE env var).
pub fn acquire(instance: &str) -> Role {
    let name = HSTRING::from(format!("Local\\notepad-rs.single{instance}"));
    unsafe {
        match CreateMutexW(None, true, &name) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    Role::Secondary
                } else {
                    // Leak the handle: the mutex lives as long as the process.
                    Role::Primary
                }
            }
            Err(_) => Role::Primary,
        }
    }
}

/// Send `paths` to the primary window; false if it never appeared.
pub fn forward(class: &[u16], paths: &[PathBuf]) -> bool {
    let payload: Vec<u16> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n")
        .encode_utf16()
        .collect();
    for _ in 0..60 {
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(class.as_ptr()), None) } {
            if !hwnd.is_invalid() {
                unsafe {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    let _ = AllowSetForegroundWindow(pid);
                    let cds = COPYDATASTRUCT {
                        dwData: COPYDATA_OPEN,
                        cbData: (payload.len() * 2) as u32,
                        lpData: payload.as_ptr() as *mut _,
                    };
                    let mut result = 0usize;
                    let sent = SendMessageTimeoutW(
                        hwnd,
                        WM_COPYDATA,
                        WPARAM(0),
                        LPARAM(&cds as *const _ as isize),
                        SMTO_ABORTIFHUNG,
                        5000,
                        Some(&mut result),
                    );
                    if sent.0 != 0 {
                        return true;
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}
