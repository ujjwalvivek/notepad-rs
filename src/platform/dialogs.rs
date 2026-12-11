//! Native (Explorer) open / save dialogs via IFileDialog. They run a nested
//! message loop, so callers must invoke them from `window::defer`.

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;

pub(crate) fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}

fn path_of(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

fn set_folder(dialog: &IFileDialog, dir: Option<&Path>) {
    if let Some(dir) = dir {
        unsafe {
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir.as_os_str()), None) {
                let _ = dialog.SetFolder(&item);
            }
        }
    }
}

pub fn open_files(hwnd: HWND, dir: Option<&Path>) -> Vec<PathBuf> {
    com_init();
    unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return Vec::new();
        };
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        set_folder(&dialog.clone().into(), dir);
        if dialog.Show(Some(hwnd)).is_err() {
            return Vec::new();
        }
        let Ok(items) = dialog.GetResults() else { return Vec::new() };
        let count = items.GetCount().unwrap_or(0);
        (0..count).filter_map(|i| items.GetItemAt(i).ok()).filter_map(|item| path_of(&item)).collect()
    }
}

pub fn save_file(hwnd: HWND, dir: Option<&Path>, name: &str) -> Option<PathBuf> {
    com_init();
    unsafe {
        let dialog = CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM);
        let all = HSTRING::from("All files (*.*)");
        let all_spec = HSTRING::from("*.*");
        let txt = HSTRING::from("Text documents (*.txt)");
        let txt_spec = HSTRING::from("*.txt");
        let filters = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(all.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) },
            COMDLG_FILTERSPEC { pszName: PCWSTR(txt.as_ptr()), pszSpec: PCWSTR(txt_spec.as_ptr()) },
        ];
        let _ = dialog.SetFileTypes(&filters);
        if !name.contains('.') {
            let _ = dialog.SetDefaultExtension(&HSTRING::from("txt"));
        }
        let _ = dialog.SetFileName(&HSTRING::from(name));
        set_folder(&dialog.clone().into(), dir);
        dialog.Show(Some(hwnd)).ok()?;
        path_of(&dialog.GetResult().ok()?)
    }
}

pub fn pick_folder(hwnd: HWND, dir: Option<&Path>) -> Option<PathBuf> {
    com_init();
    unsafe {
        let dialog = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        set_folder(&dialog.clone().into(), dir);
        dialog.Show(Some(hwnd)).ok()?;
        path_of(&dialog.GetResult().ok()?)
    }
}
