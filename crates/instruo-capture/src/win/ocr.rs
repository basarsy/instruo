//! On-device text recognition with `Windows.Media.Ocr`, used to find
//! sensitive text that is only visible in screenshots. Nothing leaves the
//! machine: the engine and its language data are part of Windows.

use std::path::Path;

use anyhow::{Context, Result, bail};
use image::{RgbaImage, imageops};
use instruo_core::{Rect, redact::OcrWord};
use windows::{
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
};

/// Images are enlarged by up to this factor before recognition...
const UPSCALE: f64 = 2.0;
/// ...but not beyond this many pixels on the long side (1080p gets 2x,
/// 1440p about 1.6x, 4K stays at 1x).
const UPSCALE_TO: f64 = 4096.0;

pub struct Ocr {
    engine: OcrEngine,
    max_dim: u32,
}

impl Ocr {
    /// Fails if no OCR language is installed for the user's languages.
    pub fn new() -> Result<Self> {
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().context(
            "no Windows OCR engine for the user's languages \
             (install one under Settings > Time & language > Language > Optional features)",
        )?;
        let max_dim = OcrEngine::MaxImageDimension().context("OcrEngine::MaxImageDimension")?;
        if max_dim == 0 {
            bail!("Windows OCR reports a maximum image size of 0");
        }
        Ok(Self { engine, max_dim })
    }

    /// Words of each recognized line, with bounds in the image's pixels.
    pub fn read_file(&self, path: &Path) -> Result<Vec<Vec<OcrWord>>> {
        let img = image::open(path)
            .with_context(|| format!("reading {}", path.display()))?
            .into_rgba8();
        self.read(&img)
            .with_context(|| format!("recognizing text in {}", path.display()))
    }

    fn read(&self, img: &RgbaImage) -> Result<Vec<Vec<OcrWord>>> {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Ok(Vec::new());
        }
        // Small UI text (8-9 pt at 100% scaling) is missed at native size,
        // so small screens are upscaled. Large screens run at high DPI
        // scaling, where text is already big enough, and upscaling them
        // would cost too much memory; they are shrunk only past the
        // engine's limit.
        let long = f64::from(w.max(h));
        let scale = (UPSCALE_TO / long)
            .clamp(1.0, UPSCALE)
            .min(f64::from(self.max_dim) / long);
        let resized;
        let src = if scale == 1.0 {
            img
        } else {
            let sw = ((f64::from(w) * scale) as u32).clamp(1, self.max_dim);
            let sh = ((f64::from(h) * scale) as u32).clamp(1, self.max_dim);
            let filter = if scale > 1.0 {
                imageops::FilterType::CatmullRom
            } else {
                imageops::FilterType::Triangle
            };
            resized = imageops::resize(img, sw, sh, filter);
            &resized
        };

        let mut bgra = src.as_raw().clone();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let buffer = writer.DetachBuffer()?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            src.width() as i32,
            src.height() as i32,
            BitmapAlphaMode::Premultiplied,
        )?;
        let result = self.engine.RecognizeAsync(&bitmap)?.join()?;

        let back = 1.0 / scale;
        let mut lines = Vec::new();
        for line in result.Lines()? {
            let mut words = Vec::new();
            for word in line.Words()? {
                let r = word.BoundingRect()?;
                let (x, y) = (f64::from(r.X) * back, f64::from(r.Y) * back);
                let (rw, rh) = (f64::from(r.Width) * back, f64::from(r.Height) * back);
                words.push(OcrWord {
                    text: word.Text()?.to_string_lossy(),
                    bounds: Rect {
                        left: x.floor() as i32,
                        top: y.floor() as i32,
                        right: (x + rw).ceil() as i32,
                        bottom: (y + rh).ceil() as i32,
                    },
                });
            }
            lines.push(words);
        }
        Ok(lines)
    }
}
