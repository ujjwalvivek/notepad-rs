//! Embed the app icon, version metadata and application manifest into the
//! Windows executable (taskbar / Explorer icon, per-monitor DPI awareness).

#[cfg(windows)]
fn main() {
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/brand/notepad-rs.ico")
        .set("ProductName", "notepad-rs")
        .set("CompanyName", "Ujjwal Vivek")
        .set("LegalCopyright", "(c) 2026 Ujjwal Vivek")
        .set("FileDescription", "notepad-rs")
        .set("OriginalFilename", "notepad-rs.exe")
        .set_manifest(MANIFEST);
    res.compile().expect("failed to compile Windows resources (winres)");
    println!("cargo:rerun-if-changed=assets/brand/notepad-rs.ico");
    println!("cargo:rerun-if-changed=scripts/build.rs");
}

#[cfg(windows)]
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

#[cfg(not(windows))]
fn main() {}
