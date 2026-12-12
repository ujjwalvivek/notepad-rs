//! The rendering layer: our own tiny "GPUI".
//!
//! Direct2D draws rects, lines, bitmaps and DirectWrite text into an HWND
//! render target. Everything is in DIPs (device-independent pixels); the
//! render target's DPI maps them to physical pixels. Device-dependent
//! resources (brushes, the icon bitmap) are dropped and rebuilt when the
//! GPU device is lost; `generation()` tells caches holding text layouts
//! with brush effects to flush.

mod image;
mod sketch;
pub use sketch::Icon;

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_numerics::Vector2;

/// RGBA color, 0xRRGGBBAA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

pub const fn rgb(hex: u32) -> Color {
    Color((hex << 8) | 0xFF)
}

pub const fn rgba(hex: u32, alpha: f32) -> Color {
    Color((hex << 8) | ((alpha * 255.0) as u32 & 0xFF))
}

impl Color {
    pub fn alpha(self, alpha: f32) -> Color {
        Color((self.0 & 0xFFFF_FF00) | ((alpha.clamp(0.0, 1.0) * 255.0) as u32))
    }

    fn d2d(self) -> D2D1_COLOR_F {
        let c = |shift: u32| ((self.0 >> shift) & 0xFF) as f32 / 255.0;
        D2D1_COLOR_F { r: c(24), g: c(16), b: c(8), a: c(0) }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Which UI text style to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Ui,
    UiStrong,
    UiSmall,
    /// Welcome page wordmark / headings.
    Display,
    Heading,
    Mono,
}

struct Formats {
    ui: IDWriteTextFormat,
    ui_strong: IDWriteTextFormat,
    ui_small: IDWriteTextFormat,
    display: IDWriteTextFormat,
    heading: IDWriteTextFormat,
    mono: IDWriteTextFormat,
}

pub struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    brushes: RefCell<HashMap<u32, ID2D1SolidColorBrush>>,
    formats: Formats,
    mono_family: &'static str,
    /// A Nerd Font for prompt icons (private-use glyphs), if installed.
    sym_family: Option<&'static str>,
    sym: Option<IDWriteTextFormat>,
    /// Editor font size (DIPs), char advance and uniform line height.
    pub mono_size: f32,
    pub adv: f32,
    pub line_h: f32,
    /// Terminal rows: tighter than editor lines (row height, baseline).
    pub term_h: f32,
    term_base: f32,
    dpi: f32,
    generation: u64,
    /// Round caps/joins for hand-drawn strokes.
    round_stroke: ID2D1StrokeStyle,
    /// Raw-BGRA bitmap drawn by `draw_bgra` (welcome page brand mark).
    bitmap: Option<(usize, ID2D1Bitmap)>,
    /// Decoded local images (markdown preview).
    images: RefCell<image::Images>,
    /// Transforms saved by nested `push_fade`.
    transforms: RefCell<Vec<windows_numerics::Matrix3x2>>,
}

fn family_exists(collection: &IDWriteFontCollection, name: &str) -> bool {
    let mut index = 0u32;
    let mut exists = windows::core::BOOL(0);
    unsafe { collection.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists) }.is_ok() && exists.as_bool()
}

fn pick(collection: &IDWriteFontCollection, candidates: &[&'static str]) -> &'static str {
    candidates.iter().copied().find(|n| family_exists(collection, n)).unwrap_or(candidates[candidates.len() - 1])
}

impl Gfx {
    pub fn new(hwnd: HWND, dpi: f32, mono_size: f32) -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut collection = None;
            dw.GetSystemFontCollection(&mut collection, false)?;
            let collection = collection.unwrap();
            let ui_family = pick(&collection, &["Segoe UI Variable Text", "Segoe UI"]);
            let mono_family = pick(&collection, &["Cascadia Mono", "Consolas"]);
            let sym_family = [
                "Symbols Nerd Font Mono",
                "Symbols Nerd Font",
                "CaskaydiaMono Nerd Font Mono",
                "CaskaydiaCove Nerd Font Mono",
                "CaskaydiaMono NF",
                "CaskaydiaCove NF",
                "Maple Mono NF",
                "Monaspace Neon NF",
                "JetBrainsMono Nerd Font Mono",
                "JetBrainsMono NF",
                "FiraCode Nerd Font Mono",
                "DepartureMono Nerd Font Mono",
                "Hack Nerd Font Mono",
                "MesloLGS NF",
                "MesloLGM Nerd Font Mono",
            ]
            .into_iter()
            .find(|n| family_exists(&collection, n));
            let make = |family: &str, size: f32, weight: DWRITE_FONT_WEIGHT| -> windows::core::Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(
                    &HSTRING::from(family),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            let formats = Formats {
                ui: make(ui_family, 12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                ui_strong: make(ui_family, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                ui_small: make(ui_family, 11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                display: make(ui_family, 34.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                heading: make(ui_family, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                mono: make(mono_family, mono_size, DWRITE_FONT_WEIGHT_NORMAL)?,
            };
            let round_stroke = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 1.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            let mut gfx = Self {
                d2d,
                dw,
                hwnd,
                rt: None,
                brushes: RefCell::new(HashMap::new()),
                formats,
                mono_family,
                sym_family,
                sym: None,
                mono_size,
                adv: 7.0,
                line_h: 20.0,
                term_h: 18.0,
                term_base: 14.0,
                dpi,
                generation: 1,
                round_stroke,
                bitmap: None,
                images: RefCell::new(image::Images::default()),
                transforms: RefCell::new(Vec::new()),
            };
            gfx.set_mono_size(mono_size)?;
            Ok(gfx)
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Change the editor font size; recomputes advance + line height.
    pub fn set_mono_size(&mut self, size: f32) -> windows::core::Result<()> {
        unsafe {
            let f = self.dw.CreateTextFormat(
                &HSTRING::from(self.mono_family),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            // Measure natural line metrics and the advance of '0'.
            let probe: Vec<u16> = "0000000000".encode_utf16().collect();
            let layout = self.dw.CreateTextLayout(&probe, &f, 10_000.0, 1_000.0)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let mut lines = [DWRITE_LINE_METRICS::default(); 1];
            let mut count = 0;
            layout.GetLineMetrics(Some(&mut lines), &mut count)?;
            let adv = metrics.widthIncludingTrailingWhitespace / 10.0;
            let line_h = (size * 1.54).round();
            let baseline = lines[0].baseline + ((line_h - lines[0].height) / 2.0);
            f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line_h, baseline.round())?;
            f.SetIncrementalTabStop(adv * 4.0)?;
            self.formats.mono = f;
            self.sym = self.sym_family.and_then(|fam| {
                let f = self.dw.CreateTextFormat(&HSTRING::from(fam), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us")).ok()?;
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                Some(f)
            });
            self.mono_size = size;
            self.adv = adv;
            self.line_h = line_h;
            self.term_h = (lines[0].height + 3.0).round();
            self.term_base = (lines[0].baseline + (self.term_h - lines[0].height) / 2.0).round();
            self.generation += 1;
        }
        Ok(())
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        self.dpi = dpi;
        if let Some(rt) = &self.rt {
            unsafe { rt.SetDpi(dpi, dpi) };
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(rt) = &self.rt {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U { width, height });
            }
        }
    }

    fn ensure_target(&mut self) -> windows::core::Result<()> {
        if self.rt.is_some() {
            return Ok(());
        }
        unsafe {
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(self.hwnd, &mut rc);
            // Software D2D: no GPU driver load (~400 ms cold), and an
            // editor's frames are cheap. NOTEPAD_GPU=1 opts into hardware.
            let kind = if std::env::var_os("NOTEPAD_GPU").is_some() {
                D2D1_RENDER_TARGET_TYPE_DEFAULT
            } else {
                D2D1_RENDER_TARGET_TYPE_SOFTWARE
            };
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: kind,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: self.dpi,
                dpiY: self.dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 },
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            let rt = self.d2d.CreateHwndRenderTarget(&props, &hprops)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            self.rt = Some(rt);
            self.brushes.borrow_mut().clear();
            self.bitmap = None;
            self.generation += 1;
        }
        Ok(())
    }

    /// Create the GPU target ahead of the first paint (startup latency).
    pub fn warm_up(&mut self) {
        let _ = self.ensure_target();
    }

    pub fn begin(&mut self) -> bool {
        if self.ensure_target().is_err() {
            return false;
        }
        unsafe { self.rt.as_ref().unwrap().BeginDraw() };
        true
    }

    /// Finish the frame. Returns false if the device was lost (the next
    /// frame recreates everything).
    pub fn end(&mut self) -> bool {
        let Some(rt) = &self.rt else { return false };
        let result = unsafe { rt.EndDraw(None, None) };
        if let Err(e) = result {
            if e.code() == D2DERR_RECREATE_TARGET {
                self.rt = None;
                    self.brushes.borrow_mut().clear();
                self.generation += 1;
                return false;
            }
        }
        true
    }

    fn rt(&self) -> &ID2D1HwndRenderTarget {
        self.rt.as_ref().expect("draw outside begin/end")
    }

    /// Draw a square premultiplied-BGRA image (bitmap cached per device).
    pub fn draw_bgra(&mut self, bytes: &'static [u8], r: Rect) {
        let key = bytes.as_ptr() as usize;
        if self.bitmap.as_ref().map(|(k, _)| *k != key).unwrap_or(true) {
            let side = (bytes.len() as f32 / 4.0).sqrt() as u32;
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bmp = unsafe { self.rt().CreateBitmap(D2D_SIZE_U { width: side, height: side }, Some(bytes.as_ptr() as *const _), side * 4, &props) };
            self.bitmap = bmp.ok().map(|b| (key, b));
        }
        if let Some((_, b)) = &self.bitmap {
            unsafe {
                self.rt().DrawBitmap(b, Some(&r.d2d()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    }

    pub fn brush(&self, color: Color) -> ID2D1SolidColorBrush {
        if let Some(b) = self.brushes.borrow().get(&color.0) {
            return b.clone();
        }
        let brush = unsafe { self.rt().CreateSolidColorBrush(&color.d2d(), None) }.expect("brush");
        self.brushes.borrow_mut().insert(color.0, brush.clone());
        brush
    }

    pub fn clear(&self, color: Color) {
        unsafe { self.rt().Clear(Some(&color.d2d())) };
    }

    pub fn fill(&self, r: Rect, color: Color) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        unsafe { self.rt().FillRectangle(&r.d2d(), &self.brush(color)) };
    }

    pub fn fill_round(&self, r: Rect, radius: f32, color: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe {
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt().FillRoundedRectangle(&rr, &self.brush(color));
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    /// An anti-aliased line (graph lanes).
    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, color: Color, width: f32) {
        unsafe {
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt().DrawLine(
                windows_numerics::Vector2 { X: x0, Y: y0 },
                windows_numerics::Vector2 { X: x1, Y: y1 },
                &self.brush(color),
                width,
                None,
            );
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    /// 1-DIP outline drawn inside `r`.
    pub fn outline(&self, r: Rect, color: Color) {
        self.fill(Rect::new(r.x, r.y, r.w, 1.0), color);
        self.fill(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0), color);
        self.fill(Rect::new(r.x, r.y, 1.0, r.h), color);
        self.fill(Rect::new(r.right() - 1.0, r.y, 1.0, r.h), color);
    }

    /// Draw what follows at `opacity`, shifted by (dx, dy) (animations).
    /// Nests: the shift adds to any enclosing fade's (the rail slides its
    /// branding along with it).
    pub fn push_fade(&self, opacity: f32, dx: f32, dy: f32) {
        unsafe {
            let rt = self.rt();
            let mut cur = windows_numerics::Matrix3x2::default();
            rt.GetTransform(&mut cur);
            self.transforms.borrow_mut().push(cur);
            rt.SetTransform(&windows_numerics::Matrix3x2 { M31: cur.M31 + dx, M32: cur.M32 + dy, ..cur });
            if let Ok(layer) = rt.CreateLayer(None) {
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: D2D_RECT_F { left: -1e6, top: -1e6, right: 1e6, bottom: 1e6 },
                    geometricMask: std::mem::ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: windows_numerics::Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 },
                    opacity: opacity.clamp(0.0, 1.0),
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                rt.PushLayer(&params, &layer);
            }
        }
    }

    pub fn pop_fade(&self) {
        unsafe {
            let rt = self.rt();
            rt.PopLayer();
            let prev = self.transforms.borrow_mut().pop().unwrap_or(windows_numerics::Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 });
            rt.SetTransform(&prev);
        }
    }

    pub fn push_clip(&self, r: Rect) {
        unsafe { self.rt().PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn pop_clip(&self) {
        unsafe { self.rt().PopAxisAlignedClip() };
    }

    fn format(&self, font: Font) -> &IDWriteTextFormat {
        match font {
            Font::Ui => &self.formats.ui,
            Font::UiStrong => &self.formats.ui_strong,
            Font::UiSmall => &self.formats.ui_small,
            Font::Display => &self.formats.display,
            Font::Heading => &self.formats.heading,
            Font::Mono => &self.formats.mono,
        }
    }

    /// A text layout for `text` (UTF-16) in `font`. `max_w` wraps when
    /// `wrap` is set; otherwise it only bounds alignment.
    /// Height of one line of UI text.
    pub fn ui_line_h(&self) -> f32 {
        let layout = self.layout(&utf16("Ag"), Font::Ui, 1000.0, false);
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = layout.GetMetrics(&mut m);
        }
        m.height.max(14.0)
    }

    pub fn layout(&self, text: &[u16], font: Font, max_w: f32, wrap: bool) -> IDWriteTextLayout {
        unsafe {
            let layout = self.dw.CreateTextLayout(text, self.format(font), max_w.max(1.0), 10_000.0).expect("layout");
            if wrap {
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            }
            layout
        }
    }

    /// Draw a UI string inside `r`, vertically centered, ellipsized.
    pub fn text(&self, s: &str, font: Font, r: Rect, color: Color, align: Align) {
        if s.is_empty() || r.w <= 0.0 {
            return;
        }
        let utf16: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&utf16, self.format(font), r.w, r.h) else { return };
            let _ = layout.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&layout) {
                let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let _ = layout.SetTrimming(&trimming, &sign);
            }
            self.draw_layout(&layout, r.x, r.y, color);
        }
    }

    pub fn measure(&self, s: &str, font: Font) -> f32 {
        let utf16: Vec<u16> = s.encode_utf16().collect();
        let layout = self.layout(&utf16, font, 10_000.0, false);
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = layout.GetMetrics(&mut m);
        }
        m.widthIncludingTrailingWhitespace
    }

    pub fn draw_layout(&self, layout: &IDWriteTextLayout, x: f32, y: f32, color: Color) {
        unsafe {
            self.rt().DrawTextLayout(
                Vector2 { X: x, Y: y },
                layout,
                &self.brush(color),
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT | D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    /// One terminal run in the mono font, on the terminal's row grid.
    pub fn term_layout(&self, text: &[u16]) -> Option<IDWriteTextLayout> {
        unsafe {
            let layout = self.dw.CreateTextLayout(text, &self.formats.mono, 10_000.0, self.term_h).ok()?;
            let _ = layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, self.term_h, self.term_base);
            Some(layout)
        }
    }

    /// A private-use glyph (Nerd Font prompt icon) in the symbol font.
    pub fn term_symbol(&self, text: &[u16]) -> Option<IDWriteTextLayout> {
        let f = self.sym.as_ref()?;
        unsafe {
            let layout = self.dw.CreateTextLayout(text, f, 10_000.0, self.term_h).ok()?;
            let _ = layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, self.term_h, self.term_base);
            Some(layout)
        }
    }

    /// Bold / italic / underline / strikethrough on a whole layout.
    pub fn style_layout(&self, layout: &IDWriteTextLayout, len: u32, bold: bool, italic: bool, underline: bool, strike: bool) {
        let range = DWRITE_TEXT_RANGE { startPosition: 0, length: len };
        unsafe {
            if bold {
                let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range);
            }
            if italic {
                let _ = layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, range);
            }
            if underline {
                let _ = layout.SetUnderline(true, range);
            }
            if strike {
                let _ = layout.SetStrikethrough(true, range);
            }
        }
    }

    /// Color a UTF-16 range of a layout (used for syntax highlighting).
    pub fn set_color(&self, layout: &IDWriteTextLayout, start: u32, len: u32, color: Color) {
        let brush = self.brush(color);
        unsafe {
            let _ = layout.SetDrawingEffect(&brush.cast::<windows::core::IUnknown>().unwrap(), DWRITE_TEXT_RANGE { startPosition: start, length: len });
        }
    }
}

/// Load the UI and editor fonts on a background thread while the window
/// is being created (DirectWrite's shared factory caches them process-wide).
pub fn prewarm_fonts() {
    std::thread::spawn(|| unsafe {
        let Ok(dw) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else { return };
        for family in ["Segoe UI Variable Text", "Cascadia Mono"] {
            if let Ok(f) = dw.CreateTextFormat(
                &HSTRING::from(family),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0,
                w!("en-us"),
            ) {
                let text: Vec<u16> = "Ag0 File {}()".encode_utf16().collect();
                if let Ok(layout) = dw.CreateTextLayout(&text, &f, 500.0, 50.0) {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    let _ = layout.GetMetrics(&mut m);
                }
            }
        }
    });
}

/// Encode a str to UTF-16 (helper for layouts).
pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

