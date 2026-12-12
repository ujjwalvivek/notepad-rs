//! Local images for the markdown preview: decoded once per file with WIC
//! (PNG, JPEG, GIF, BMP, TIFF...) into memory, so the file isn't kept open;
//! device bitmaps are rebuilt after device loss.
//! Only touched when a preview contains an image, so startup stays COM-free.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::core::HSTRING;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use super::{Gfx, Rect};

/// Skip absurd files rather than stall the preview.
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;

pub(super) struct Img {
    /// Pixels copied into memory (the file is released right after decode).
    source: IWICBitmap,
    w: u32,
    h: u32,
    bitmap: Option<(u64, ID2D1Bitmap)>,
}

#[derive(Default)]
pub(super) struct Images {
    wic: Option<IWICImagingFactory>,
    cache: HashMap<PathBuf, Option<Img>>,
}

impl Images {
    fn load(&mut self, path: &Path) -> Option<Img> {
        if std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(true) {
            return None;
        }
        unsafe {
            if self.wic.is_none() {
                crate::platform::dialogs::com_init();
                self.wic = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            }
            let wic = self.wic.as_ref()?;
            let decoder = wic
                .CreateDecoderFromFilename(&HSTRING::from(path.as_os_str()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let (mut w, mut h) = (0u32, 0u32);
            frame.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
                return None;
            }
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
            // Copy the pixels so the decoder (and its file handle) can go:
            // previewed images must never be locked against editing.
            let pixels = wic.CreateBitmapFromSource(&conv, WICBitmapCacheOnLoad).ok()?;
            Some(Img { source: pixels, w, h, bitmap: None })
        }
    }
}

impl Gfx {
    /// Natural size (pixels as DIPs), decoding on first use.
    pub fn image_size(&self, path: &Path) -> Option<(f32, f32)> {
        let mut images = self.images.borrow_mut();
        if !images.cache.contains_key(path) {
            let img = images.load(path);
            images.cache.insert(path.to_path_buf(), img);
        }
        images.cache.get(path)?.as_ref().map(|i| (i.w as f32, i.h as f32))
    }

    pub fn draw_image(&self, path: &Path, r: Rect) {
        let gen = self.generation();
        let mut images = self.images.borrow_mut();
        let Some(Some(img)) = images.cache.get_mut(path) else { return };
        if img.bitmap.as_ref().map(|(g, _)| *g != gen).unwrap_or(true) {
            img.bitmap = unsafe { self.rt().CreateBitmapFromWicBitmap(&img.source, None) }.ok().map(|b| (gen, b));
        }
        if let Some((_, b)) = &img.bitmap {
            unsafe {
                self.rt().DrawBitmap(b, Some(&r.d2d()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    }
}
