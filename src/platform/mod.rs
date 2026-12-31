//! Win32 platform layer: window + input, clipboard, dialogs, single instance,
//! Notepad replacement, File Explorer entries.

pub mod clipboard;
pub mod dialogs;
pub mod explorer;
pub mod instance;
pub mod notepad;
mod registry;
pub mod window;
