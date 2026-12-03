//! Turns a raw step screenshot into the image shown in the document:
//! cropped to the active window and with the clicked element outlined.

use std::path::Path;

use anyhow::{Context, Result};
use image::{Rgba, RgbaImage, imageops};
use imageproc::{
    drawing::{draw_filled_rect_mut, draw_hollow_rect_mut},
    rect::Rect as IpRect,
};
use instruo_core::{Point, Rect, Step, redact::StepMask};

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

/// A rendered step image plus where it came from on the screen.
#[derive(Debug, Clone)]
pub struct RenderedStep {
    pub image: RgbaImage,
    /// The crop rectangle in screen coordinates, before any downscale.
    pub crop: Rect,
}

impl RenderedStep {
    /// Image pixels per screen pixel, per axis. The x and y factors differ
    /// marginally after a downscale rounds the height down, so each axis uses
    /// its own for exactness.
    fn scale(&self) -> (f32, f32) {
        (
            self.crop.width() as f32 / self.image.width() as f32,
            self.crop.height() as f32 / self.image.height() as f32,
        )
    }

    /// The screen pixel under image position `(x, y)`, rounded to the nearest.
    pub fn image_to_screen(&self, x: f32, y: f32) -> Point {
        let (sx, sy) = self.scale();
        Point {
            x: self.crop.left + (x * sx).round() as i32,
            y: self.crop.top + (y * sy).round() as i32,
        }
    }

    /// `r` (screen coordinates) as `[left, top, right, bottom]` in image pixels.
    pub fn screen_rect_to_image(&self, r: Rect) -> [f32; 4] {
        let (sx, sy) = self.scale();
        [
            (r.left - self.crop.left) as f32 / sx,
            (r.top - self.crop.top) as f32 / sy,
            (r.right - self.crop.left) as f32 / sx,
            (r.bottom - self.crop.top) as f32 / sy,
        ]
    }
}

/// The screen-coordinate box for a drag from image point `a` to `b`, in any
/// direction. Both points are clamped to the image. Returns `None` when the
/// box is under 4x4 screen pixels, so a stray click does not add a redaction.
pub fn box_from_drag(r: &RenderedStep, a: (f32, f32), b: (f32, f32)) -> Option<Rect> {
    let (w, h) = (r.image.width() as f32, r.image.height() as f32);
    let clamp = |p: (f32, f32)| r.image_to_screen(p.0.clamp(0.0, w), p.1.clamp(0.0, h));
    let (a, b) = (clamp(a), clamp(b));
    let rect = Rect {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    };
    (rect.width() >= 4 && rect.height() >= 4).then_some(rect)
}

/// Returns `None` if the step has no screenshot, or if its file is missing
/// (see [`crate::missing_screenshots`]). `mask` is applied to the full
/// screenshot first, so nothing it covers survives cropping or scaling.
pub fn render_step(
    session_dir: &Path,
    step: &Step,
    mask: &StepMask,
    opts: RenderOptions,
) -> Result<Option<RgbaImage>> {
    Ok(render_step_layout(session_dir, step, mask, opts)?.map(|r| r.image))
}

/// Like [`render_step`], also returning the crop so positions in the image
/// can be mapped back to screen coordinates.
pub fn render_step_layout(
    session_dir: &Path,
    step: &Step,
    mask: &StepMask,
    opts: RenderOptions,
) -> Result<Option<RenderedStep>> {
    let Some(shot) = &step.screenshot else {
        return Ok(None);
    };
    let path = session_dir.join(&shot.file);
    if !path.exists() {
        return Ok(None);
    }
    let mut img = image::open(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .into_rgba8();

    let screen = shot.screen_rect();
    apply_mask(&mut img, screen, mask);
    let (crop, highlight) = layout(
        screen,
        step.window.bounds,
        step.highlight(),
        opts.crop_to_window,
    );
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

    if let Some(h) = highlight {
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
    Ok(Some(RenderedStep { image: img, crop }))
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

/// Where to crop a screenshot and where to draw the highlight around the
/// clicked `element`, in screen coordinates. The highlight's padding is
/// clipped to the crop: it must never widen it, or an element that fills its
/// window would pull in the whole desktop around it.
fn layout(
    screen: Rect,
    window: Option<Rect>,
    element: Option<Rect>,
    crop_to_window: bool,
) -> (Rect, Option<Rect>) {
    let element = element.and_then(|e| e.intersect(&screen));
    let crop = crop_rect(screen, window, element, crop_to_window);
    let highlight = element.and_then(|e| {
        Rect {
            left: e.left - PAD,
            top: e.top - PAD,
            right: e.right + PAD,
            bottom: e.bottom + PAD,
        }
        .intersect(&crop)
    });
    (crop, highlight)
}

/// Window bounds clipped to the screenshot, widened just enough to include
/// an element drawn outside the window (e.g. a popup menu), so the rest of
/// the desktop stays out of the document.
fn crop_rect(
    screen: Rect,
    window: Option<Rect>,
    element: Option<Rect>,
    crop_to_window: bool,
) -> Rect {
    if !crop_to_window {
        return screen;
    }
    let Some(win) = window.and_then(|w| w.intersect(&screen)) else {
        return screen;
    };
    match element.and_then(|e| e.intersect(&screen)) {
        Some(e) => Rect {
            left: win.left.min(e.left),
            top: win.top.min(e.top),
            right: win.right.max(e.right),
            bottom: win.bottom.max(e.bottom),
        },
        None => win,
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
    fn widens_crop_just_enough_for_element_outside_window() {
        let h = Rect {
            left: 1000,
            top: 200,
            right: 1060,
            bottom: 230,
        };
        assert_eq!(
            crop_rect(SCREEN, Some(WIN), Some(h), true),
            Rect {
                left: 100,
                top: 100,
                right: 1060,
                bottom: 700
            }
        );
    }

    /// Regression: Windows 11 Notepad's editor nearly fills its window. The
    /// padded highlight used to stick out past the window, which made the
    /// export keep the whole screen, desktop and other apps included.
    #[test]
    fn element_filling_window_still_crops_to_window() {
        let win = Rect {
            left: 265,
            top: 110,
            right: 1255,
            bottom: 745,
        };
        let element = Rect {
            left: 266,
            top: 152,
            right: 1254,
            bottom: 624,
        };
        let (crop, highlight) = layout(SCREEN, Some(win), Some(element), true);
        assert_eq!(crop, win);
        // The padding is clipped to the crop, so the outline stays visible.
        assert_eq!(
            highlight,
            Some(Rect {
                left: 265,
                top: 148,
                right: 1255,
                bottom: 628
            })
        );
    }

    #[test]
    fn highlight_padding_is_kept_inside_window() {
        let element = Rect {
            left: 200,
            top: 200,
            right: 260,
            bottom: 230,
        };
        let (crop, highlight) = layout(SCREEN, Some(WIN), Some(element), true);
        assert_eq!(crop, WIN);
        assert_eq!(
            highlight,
            Some(Rect {
                left: 196,
                top: 196,
                right: 264,
                bottom: 234
            })
        );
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

    use instruo_core::{Action, MouseButton, Screenshot, WindowInfo};

    /// A white screenshot of `w`x`h` on disk and a step with the window `WIN`
    /// and a click inside it.
    fn fixture(name: &str, w: u32, h: u32) -> (std::path::PathBuf, Step) {
        let dir =
            std::env::temp_dir().join(format!("instruo-render-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        RgbaImage::from_pixel(w, h, WHITE)
            .save(dir.join("shot.png"))
            .unwrap();
        let step = Step {
            at_ms: 0,
            action: Action::Click {
                button: MouseButton::Left,
            },
            point: Some(Point { x: 230, y: 215 }),
            element: None,
            window: WindowInfo {
                bounds: Some(WIN),
                ..WindowInfo::default()
            },
            screenshot: Some(Screenshot {
                file: "shot.png".into(),
                origin: Point { x: 0, y: 0 },
                width: w,
                height: h,
            }),
            text: None,
            manual_redactions: Vec::new(),
        };
        (dir, step)
    }

    fn no_mask() -> StepMask {
        StepMask {
            blank: false,
            rects: vec![],
        }
    }

    #[test]
    fn layout_crop_matches_window() {
        let (dir, step) = fixture("crop", 1920, 1080);
        let r = render_step_layout(&dir, &step, &no_mask(), RenderOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(r.crop, WIN);
        assert_eq!(r.image.dimensions(), (800, 600));
    }

    #[test]
    fn render_step_unchanged_by_refactor() {
        let (dir, step) = fixture("same", 1920, 1080);
        let mask = StepMask {
            blank: false,
            rects: vec![Rect {
                left: 300,
                top: 300,
                right: 400,
                bottom: 350,
            }],
        };
        let opts = RenderOptions::default();
        let a = render_step(&dir, &step, &mask, opts).unwrap().unwrap();
        let b = render_step_layout(&dir, &step, &mask, opts)
            .unwrap()
            .unwrap();
        assert_eq!(a.as_raw(), b.image.as_raw());
    }

    #[test]
    fn downscaled_mapping_round_trips() {
        let (dir, step) = fixture("scale", 3200, 1800);
        let opts = RenderOptions {
            crop_to_window: false,
            max_width: 1600,
        };
        let r = render_step_layout(&dir, &step, &no_mask(), opts)
            .unwrap()
            .unwrap();
        assert_eq!(r.image.width(), 1600);
        assert_eq!(r.image_to_screen(800.0, 0.0).x, r.crop.left + 1600);
        let back = r.screen_rect_to_image(Rect {
            left: 1600,
            top: 0,
            right: 3200,
            bottom: 1800,
        });
        assert_eq!(back, [800.0, 0.0, 1600.0, 900.0]);
    }

    #[test]
    fn drag_outside_image_is_clamped() {
        let (dir, step) = fixture("clamp", 1920, 1080);
        let r = render_step_layout(&dir, &step, &no_mask(), RenderOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            box_from_drag(&r, (-50.0, -50.0), (99999.0, 99999.0)),
            Some(r.crop)
        );
        // Any drag direction.
        assert_eq!(
            box_from_drag(&r, (99999.0, 99999.0), (-50.0, -50.0)),
            Some(r.crop)
        );
    }

    #[test]
    fn tiny_drag_is_ignored() {
        let (dir, step) = fixture("tiny", 1920, 1080);
        let r = render_step_layout(&dir, &step, &no_mask(), RenderOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(box_from_drag(&r, (10.0, 10.0), (12.0, 12.0)), None);
        assert!(box_from_drag(&r, (10.0, 10.0), (14.0, 14.0)).is_some());
    }

    #[test]
    fn render_layout_missing_file_is_none() {
        let (dir, step) = fixture("missing", 100, 100);
        std::fs::remove_file(dir.join("shot.png")).unwrap();
        let r = render_step_layout(&dir, &step, &no_mask(), RenderOptions::default()).unwrap();
        assert!(r.is_none());
    }
}
