//! Embed the app icon + version metadata into the Windows executable
//! (taskbar / Explorer / shortcut icon).

#[cfg(windows)]
fn main() {
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/brand/notepad-rs.ico")
        .set("ProductName", "notepad-rs")
        .set(
            "FileDescription",
            "notepad-rs - a mini Notepad++ for Windows",
        )
        .set("OriginalFilename", "notepad-rs.exe");
    res.compile()
        .expect("failed to compile Windows resources (winres)");
    println!("cargo:rerun-if-changed=assets/brand/notepad-rs.ico");
    println!("cargo:rerun-if-changed=build.rs");
}

#[cfg(not(windows))]
fn main() {}
