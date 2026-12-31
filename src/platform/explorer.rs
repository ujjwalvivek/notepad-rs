//! File Explorer: "Open with notepad-rs" on every file's right-click menu,
//! and notepad-rs offered in Open with / Default apps for the file types it
//! knows. It never makes itself the default: Windows leaves that to the user.
//!
//! Everything is per user (HKCU), so no administrator is needed.

use std::path::{Path, PathBuf};

use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

use super::registry::{self as reg, program_of, same_path};
use crate::text::syntax;

const ROOT: HKEY = HKEY_CURRENT_USER;
const BASE: &str = "Software";
/// Our file class; its key also holds the Default apps description.
const PROG_ID: &str = "notepad-rs.document";
const VERB: &str = r"Classes\*\shell\notepad-rs.open";
const APP: &str = "notepad-rs";

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Off,
    Here,
    OtherCopy(PathBuf),
}

pub fn status() -> State {
    std::env::current_exe().map(|exe| status_in(BASE, &exe)).unwrap_or(State::Off)
}

pub fn set(on: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let result = if on { add(BASE, &exe) } else { remove(BASE) };
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    result.map_err(|e| windows::core::Error::from_hresult(e.to_hresult()).message())
}

fn extensions() -> impl Iterator<Item = &'static str> {
    syntax::LANGS.iter().flat_map(|l| l.exts.iter().copied()).chain(["env", "gitignore"])
}

fn status_in(base: &str, exe: &Path) -> State {
    match reg::read(ROOT, &format!("{base}\\{VERB}\\command"), "").and_then(|c| program_of(&c)) {
        Some(p) if same_path(&p, exe) => State::Here,
        Some(p) => State::OtherCopy(p),
        None => State::Off,
    }
}

fn add(base: &str, exe: &Path) -> reg::Result<()> {
    let set = |key: &str, name: &str, value: &str| reg::write(ROOT, &format!("{base}\\{key}"), name, value);
    let command = format!("\"{}\" \"%1\"", exe.display());
    let icon = format!("\"{}\",0", exe.display());

    set(VERB, "", "Open with notepad-rs")?;
    set(VERB, "Icon", &icon)?;
    set(&format!("{VERB}\\command"), "", &command)?;

    let class = format!("Classes\\{PROG_ID}");
    set(&class, "", "Text file")?;
    set(&format!("{class}\\DefaultIcon"), "", &icon)?;
    set(&format!("{class}\\shell\\open\\command"), "", &command)?;
    set(&format!("{class}\\Application"), "ApplicationName", APP)?;

    let caps = format!("{class}\\Capabilities");
    set(&caps, "ApplicationName", APP)?;
    set(&caps, "ApplicationDescription", "A native text editor for Windows.")?;
    for ext in extensions() {
        set(&format!("{caps}\\FileAssociations"), &format!(".{ext}"), PROG_ID)?;
        set(&format!("Classes\\.{ext}\\OpenWithProgids"), PROG_ID, "")?;
    }
    set("RegisteredApplications", APP, &format!("{base}\\{caps}"))
}

fn remove(base: &str) -> reg::Result<()> {
    reg::delete_value(ROOT, &format!("{base}\\RegisteredApplications"), APP)?;
    for ext in extensions() {
        reg::delete_value(ROOT, &format!("{base}\\Classes\\.{ext}\\OpenWithProgids"), PROG_ID)?;
    }
    reg::delete_tree(ROOT, &format!("{base}\\Classes\\{PROG_ID}"))?;
    reg::delete_tree(ROOT, &format!("{base}\\{VERB}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::registry::TestKey;

    #[test]
    fn adds_and_removes_only_its_own_entries() {
        let k = TestKey::new("explorer");
        let read = |key: &str, name: &str| reg::read(ROOT, &format!("{}\\{key}", k.0), name);
        // Entries of another editor, and of a hand-made setup.
        reg::write(ROOT, &format!("{}\\Classes\\.txt\\OpenWithProgids", k.0), "other.txt", "").unwrap();
        reg::write(ROOT, &format!("{}\\Classes\\notepad-rs.file", k.0), "", "mine").unwrap();

        let here = Path::new(r"C:\My Apps\notepad-rs.exe");
        let old = Path::new(r"D:\old\notepad-rs.exe");
        assert_eq!(status_in(&k.0, here), State::Off);
        add(&k.0, old).unwrap();
        assert_eq!(status_in(&k.0, here), State::OtherCopy(old.into()));
        add(&k.0, here).unwrap();
        assert_eq!(status_in(&k.0, here), State::Here);
        assert_eq!(read(&format!("{VERB}\\command"), "").as_deref(), Some(r#""C:\My Apps\notepad-rs.exe" "%1""#));
        assert_eq!(read(r"Classes\.rs\OpenWithProgids", PROG_ID).as_deref(), Some(""));
        // Default apps finds the file types through this path.
        let caps = read("RegisteredApplications", APP).unwrap();
        assert_eq!(reg::read(ROOT, &format!("{caps}\\FileAssociations"), ".txt").as_deref(), Some(PROG_ID));

        remove(&k.0).unwrap();
        assert_eq!(status_in(&k.0, here), State::Off);
        assert_eq!(read(r"Classes\.txt\OpenWithProgids", PROG_ID), None);
        assert_eq!(read("RegisteredApplications", APP), None);
        assert_eq!(read(&format!("Classes\\{PROG_ID}"), ""), None);
        assert_eq!(read(r"Classes\.txt\OpenWithProgids", "other.txt").as_deref(), Some(""));
        assert_eq!(read(r"Classes\notepad-rs.file", "").as_deref(), Some("mine"));
        remove(&k.0).unwrap();
    }
}
