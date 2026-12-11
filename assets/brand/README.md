# notepad-rs brand

The mark is a **notepad crab**: a cream notepad page with googly eyes on stalks,
a smile and blush, Rust-orange pincers, legs, spiral binding and caret, and
three lines of code. One dark sticker outline keeps it readable on light and
dark backgrounds, from 16 px up.

| File | What |
|---|---|
| `mark.svg` | The source. Everything else is generated from it. |
| `icon-<size>.png` | 16, 20, 24, 32, 40, 48, 64, 128, 256 and 512 px |
| `notepad-rs.ico` | Windows icon (16 to 256 px), for the exe and shortcuts |
| `banner.png` | 1280x640, for the README or a repo social preview |

Rebuild after editing `mark.svg` (Windows, PowerShell 7, Microsoft Edge):

```powershell
pwsh assets/brand/brand.ps1
```

Colours: outline `#17181A` (the app's background), page `#F4F1E8`, orange
`#F26B3A`, code lines `#8A8D93`, blush `#FF8FA3`. The banner uses the app's
palette from DESIGN.md (`#17181A`, `#DCDCDC`, `#8A8D93`).

Not done yet: embedding `notepad-rs.ico` into the exe (a `build.rs` with a
Windows resource) and setting it as the window icon.
