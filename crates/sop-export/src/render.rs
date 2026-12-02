//! Turns a raw step screenshot into the image shown in the document:
//! cropped to the active window and with the clicked element outlined.

use std::path::Path;

use anyhow::{Context, Result};
use image::{Rgba, RgbaImage, imageops};
use imageproc::{
    drawing::{draw_filled_rect_mut, draw_hollow_rect_mut},
    rect::Rect as IpRect,
};
use sop_core::{Point, Rect, Step, redact::StepMask};

const HIGHLIGHT: Rgba<u8> = Rgba([230, 30, 40, 255]);
const REDACTION: Rgba<u8> = Rgba([0, 0, 0, 255]);
/// Padding around redacted areas, in screen pixels.
const REDACT_PAD: i32 = 2;
/// Padding around the highlight, in screen pixels.
const PAD: i32 = 4;

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    /// Crop to the step's top-level window instead of the whole monitor.
    pub crop_to_window: bool,
    /// Downscale wider images to this width to keep documents small.
    pub max_width: u32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            crop_to_window: true,
            max_width: 1600,
        }
    }
}

/// Returns `None` if the step has no screenshot. `mask` is applied to the
/// full screenshot first, so nothing it covers survives cropping or scaling.
pub fn render_step(
    session_dir: &Path,
    step: &Step,
    mask: &StepMask,
    opts: RenderOptions,
) -> Result<Option<RgbaImage>> {
    let Some(shot) = &step.screenshot else {
        return Ok(None);
    };
    let path = session_dir.join(&shot.file);
    if !path.exists() {
        // A recording that crashed can reference a screenshot that was still
        // queued for writing; export the step without an image.
        eprintln!("warning: missing screenshot {}", path.display());
        return Ok(None);
    }
    let mut img = image::open(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .into_rgba8();

    let screen = shot.screen_rect();
    apply_mask(&mut img, screen, mask);
    let highlight = step.highlight().and_then(|h| {
        let padded = Rect {
            left: h.left - PAD,
            top: h.top - PAD,
            right: h.right + PAD,
            bottom: h.bottom + PAD,
        };
        padded.intersect(&screen)
    });

    let crop = crop_rect(screen, step.window.bounds, highlight, opts.crop_to_window);
    let rel = crop.relative_to(shot.origin);
    let mut img = if crop == screen {
        img
    } else {
        imageops::crop(
            &mut img,
            rel.left as u32,
            rel.top as u32,
            rel.width() as u32,
            rel.height() as u32,
        )
        .to_image()
    };

    if let Some(h) = highlight.and_then(|h| h.intersect(&crop)) {
        let h = h.relative_to(Point {
            x: crop.left,
            y: crop.top,
        });
        // Thickness scales with image size so it survives downscaling.
        let thickness = (img.width().max(img.height()) / 400).clamp(2, 6) as i32;
        for i in 0..thickness {
            let (w, hgt) = (h.width() + 2 * i, h.height() + 2 * i);
            if w > 0 && hgt > 0 {
                draw_hollow_rect_mut(
                    &mut img,
                    IpRect::at(h.left - i, h.top - i).of_size(w as u32, hgt as u32),
                    HIGHLIGHT,
                );
            }
        }
    }

    if img.width() > opts.max_width {
        let h =
            (u64::from(img.height()) * u64::from(opts.max_width) / u64::from(img.width())) as u32;
        img = imageops::resize(
            &img,
            opts.max_width,
            h.max(1),
            imageops::FilterType::Triangle,
        );
    }
    Ok(Some(img))
}

/// Blacks out `mask` in a screenshot whose top-left pixel is at `screen`'s
/// origin.
fn apply_mask(img: &mut RgbaImage, screen: Rect, mask: &StepMask) {
    if mask.blank {
        for px in img.pixels_mut() {
            *px = REDACTION;
        }
        return;
    }
    let origin = Point {
        x: screen.left,
        y: screen.top,
    };
    for r in &mask.rects {
        let padded = Rect {
            left: r.left - REDACT_PAD,
            top: r.top - REDACT_PAD,
            right: r.right + REDACT_PAD,
            bottom: r.bottom + REDACT_PAD,
        };
        if let Some(r) = padded.intersect(&screen) {
            let r = r.relative_to(origin);
            draw_filled_rect_mut(
                img,
                IpRect::at(r.left, r.top).of_size(r.width() as u32, r.height() as u32),
                REDACTION,
            );
        }
    }
}

/// Window bounds clipped to the screenshot, unless that would cut off the
/// highlight (e.g. a popup menu drawn outside its owner window).
fn crop_rect(
    screen: Rect,
    window: Option<Rect>,
    highlight: Option<Rect>,
    crop_to_window: bool,
) -> Rect {
    if !crop_to_window {
        return screen;
    }
    let Some(win) = window.and_then(|w| w.intersect(&screen)) else {
        return screen;
    };
    match highlight {
        Some(h) if h.intersect(&win) != Some(h) => screen,
        _ => win,
    }
}

pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .context("encoding PNG")?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    const WIN: Rect = Rect {
        left: 100,
        top: 100,
        right: 900,
        bottom: 700,
    };

    #[test]
    fn crops_to_window_when_highlight_inside() {
        let h = Rect {
            left: 200,
            top: 200,
            right: 260,
            bottom: 230,
        };
        assert_eq!(crop_rect(SCREEN, Some(WIN), Some(h), true), WIN);
    }

    #[test]
    fn keeps_full_screen_when_highlight_outside_window() {
        let h = Rect {
            left: 1000,
            top: 200,
            right: 1060,
            bottom: 230,
        };
        assert_eq!(crop_rect(SCREEN, Some(WIN), Some(h), true), SCREEN);
    }

    #[test]
    fn window_partly_offscreen_is_clipped() {
        let win = Rect {
            left: -50,
            top: 10,
            right: 500,
            bottom: 400,
        };
        assert_eq!(
            crop_rect(SCREEN, Some(win), None, true),
            Rect {
                left: 0,
                top: 10,
                right: 500,
                bottom: 400
            }
        );
    }

    #[test]
    fn crop_disabled() {
        assert_eq!(crop_rect(SCREEN, Some(WIN), None, false), SCREEN);
    }

    const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);

    #[test]
    fn mask_rects_are_blacked_out_in_screen_coordinates() {
        // Screenshot of a secondary monitor whose origin is not (0, 0).
        let screen = Rect {
            left: 1920,
            top: 100,
            right: 1940,
            bottom: 120,
        };
        let mut img = RgbaImage::from_pixel(20, 20, WHITE);
        let mask = StepMask {
            blank: false,
            rects: vec![Rect {
                left: 1925,
                top: 105,
                right: 1930,
                bottom: 110,
            }],
        };
        apply_mask(&mut img, screen, &mask);
        // Inside, including the padding.
        assert_eq!(*img.get_pixel(5, 5), REDACTION);
        assert_eq!(*img.get_pixel(3, 3), REDACTION);
        assert_eq!(*img.get_pixel(11, 11), REDACTION);
        // Outside.
        assert_eq!(*img.get_pixel(0, 0), WHITE);
        assert_eq!(*img.get_pixel(15, 15), WHITE);
    }

    #[test]
    fn mask_rects_outside_the_screenshot_are_ignored() {
        let mut img = RgbaImage::from_pixel(10, 10, WHITE);
        let mask = StepMask {
            blank: false,
            rects: vec![Rect {
                left: 500,
                top: 500,
                right: 600,
                bottom: 600,
            }],
        };
        apply_mask(&mut img, SCREEN, &mask);
        assert!(img.pixels().all(|p| *p == WHITE));
    }

    #[test]
    fn blank_mask_covers_everything() {
        let mut img = RgbaImage::from_pixel(10, 10, WHITE);
        let mask = StepMask {
            blank: true,
            rects: vec![],
        };
        apply_mask(&mut img, SCREEN, &mask);
        assert!(img.pixels().all(|p| *p == REDACTION));
    }
}
