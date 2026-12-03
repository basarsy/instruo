//! Step previews, rendered on a worker thread exactly the way the export
//! renders them (`prepare_export` + `render_step_layout`), and the texture
//! of the one being shown.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread,
};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use instruo_app::doc::{edited_index, only_boxes_differ};
use instruo_core::{
    Session,
    edits::{Edits, StepSource},
    ocr_cache::OcrCache,
    redact::{Exclusions, Redactor},
};
use instruo_export::{
    DocOverrides, RenderOptions, prepare_export,
    render::{RenderedStep, render_step_layout},
};

/// What a preview was rendered from. A preview is current only while all
/// three match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub version: u64,
    pub ocr_generation: u64,
    pub entry: usize,
}

/// How the step looks in the export.
pub enum Outcome {
    Image {
        rendered: RenderedStep,
        texture: TextureHandle,
        /// The screenshot had no OCR result yet, so text in it may not be
        /// blacked out.
        unscanned: bool,
    },
    /// The step has a screenshot but its file is gone.
    Missing,
    /// No image in the export (no screenshot, or the step is not shown).
    NoImage,
    Failed(String),
}

pub struct Preview {
    pub key: Key,
    /// The entry's source when rendered; a preview of another step at the
    /// same index (after an add or undo) is never shown.
    pub source: StepSource,
    /// The edits it was rendered from.
    pub edits: Edits,
    pub outcome: Outcome,
}

struct Request {
    key: Key,
    edits: Edits,
}

enum Rendered {
    Image {
        rendered: RenderedStep,
        pixels: ColorImage,
        unscanned: bool,
    },
    Missing,
    NoImage,
    Failed(String),
}

struct Done {
    key: Key,
    source: Option<StepSource>,
    edits: Edits,
    rendered: Rendered,
}

/// The preview worker plus the last preview received. The worker exits
/// when this is dropped.
pub struct Previews {
    requests: Sender<Request>,
    results: Receiver<Done>,
    requested: Option<Key>,
    /// The worker is gone (it panicked): nothing more will render.
    stopped: bool,
    pub shown: Option<Preview>,
}

impl Previews {
    pub fn new(
        ctx: egui::Context,
        session_dir: PathBuf,
        raw: Arc<Session>,
        ocr: Arc<Mutex<OcrCache>>,
    ) -> Self {
        let (requests, request_rx) = channel::<Request>();
        let (done_tx, results) = channel();
        thread::spawn(move || {
            let mut cache: Option<(u64, OcrCache)> = None;
            while let Ok(mut req) = request_rx.recv() {
                // Only the newest request matters.
                while let Ok(newer) = request_rx.try_recv() {
                    req = newer;
                }
                let generation = req.key.ocr_generation;
                if cache.as_ref().is_none_or(|(g, _)| *g != generation) {
                    let snapshot = ocr.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    cache = Some((generation, snapshot));
                }
                let ocr_cache = cache.as_ref().map(|(_, c)| c).expect("set above");
                let entry = req.key.entry;
                let done = Done {
                    key: req.key,
                    source: req.edits.steps.get(entry).map(|e| e.source.clone()),
                    rendered: render(&session_dir, &raw, &req.edits, ocr_cache, entry),
                    edits: req.edits,
                };
                if done_tx.send(done).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Previews {
            requests,
            results,
            requested: None,
            stopped: false,
            shown: None,
        }
    }

    /// Takes finished renders and asks for `want` if it is not shown yet.
    /// Results for another entry or another step at that index are dropped;
    /// an older result for the same step is kept until the current one
    /// arrives only when just this entry's boxes changed since.
    pub fn update(&mut self, ctx: &egui::Context, want: Key, source: StepSource, edits: &Edits) {
        loop {
            let done = match self.results.try_recv() {
                Ok(done) => done,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stopped = true;
                    break;
                }
            };
            if done.key.entry != want.entry || done.source.as_ref() != Some(&source) {
                continue;
            }
            let outcome = match done.rendered {
                Rendered::Image {
                    rendered,
                    pixels,
                    unscanned,
                } => Outcome::Image {
                    rendered,
                    texture: ctx.load_texture("step-preview", pixels, TextureOptions::LINEAR),
                    unscanned,
                },
                Rendered::Missing => Outcome::Missing,
                Rendered::NoImage => Outcome::NoImage,
                Rendered::Failed(e) => Outcome::Failed(e),
            };
            self.shown = Some(Preview {
                key: done.key,
                source: source.clone(),
                edits: done.edits,
                outcome,
            });
        }
        // An older render may stand in only while the edits differ from its
        // own solely in this entry's boxes, which the editor draws on top.
        // Anything else (terms, details, text, undo) could mean less masking
        // than the export, so the spinner shows alone.
        if self.shown.as_ref().is_some_and(|p| {
            p.key.entry != want.entry
                || p.source != source
                || (p.key != want && !only_boxes_differ(&p.edits, edits, want.entry))
        }) {
            self.shown = None;
        }
        let have = self.shown.as_ref().is_some_and(|p| p.key == want);
        if !have && self.requested != Some(want) {
            let request = Request {
                key: want,
                edits: edits.clone(),
            };
            if self.requests.send(request).is_err() {
                self.stopped = true;
            } else {
                self.requested = Some(want);
            }
        }
    }

    /// Whether the worker has stopped, so a preview not shown yet never
    /// will be.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// The preview to draw and whether it is current.
    pub fn get(&self, want: Key) -> Option<(&Preview, bool)> {
        self.shown.as_ref().map(|p| (p, p.key == want))
    }
}

/// Renders the step `entry` of the edited session the way the export does.
fn render(
    session_dir: &Path,
    raw: &Session,
    edits: &Edits,
    ocr: &OcrCache,
    entry: usize,
) -> Rendered {
    let Some(index) = edited_index(edits, entry) else {
        return Rendered::NoImage;
    };
    let redactor = match Redactor::new(&[]) {
        Ok(r) => r.with_terms(&edits.redaction.always_black_out),
        Err(e) => return Rendered::Failed(format!("{e:#}")),
    };
    let render = RenderOptions::default();
    let prepared = match prepare_export(
        session_dir,
        raw,
        edits,
        &redactor,
        &Exclusions::default(),
        ocr,
        &DocOverrides::default(),
        render,
    ) {
        Ok(p) => p,
        Err(e) => return Rendered::Failed(e.to_string()),
    };
    let (Some(step), Some(mask)) = (
        prepared.redacted.session().steps.get(index),
        prepared.redacted.mask(index),
    ) else {
        return Rendered::Failed(format!("step {} has no redaction mask", index + 1));
    };
    match render_step_layout(session_dir, step, mask, render) {
        Ok(Some(rendered)) => {
            let size = [
                rendered.image.width() as usize,
                rendered.image.height() as usize,
            ];
            let pixels = ColorImage::from_rgba_unmultiplied(size, rendered.image.as_raw());
            let unscanned = step
                .screenshot
                .as_ref()
                .is_some_and(|s| prepared.unscanned.contains(&s.file));
            Rendered::Image {
                rendered,
                pixels,
                unscanned,
            }
        }
        Ok(None) if step.screenshot.is_some() => Rendered::Missing,
        Ok(None) => Rendered::NoImage,
        Err(e) => Rendered::Failed(format!("{e:#}")),
    }
}

const MIN_HEIGHT: f32 = 240.0;

/// A framed area of the preview's size around `contents`, centered.
pub fn framed(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_size(egui::vec2(ui.available_width(), MIN_HEIGHT));
        ui.centered_and_justified(contents);
    });
}

/// The preview area while the step renders or its screenshot is checked,
/// or the reason it never will when the worker has `stopped`.
pub fn waiting(ui: &mut egui::Ui, stopped: bool) {
    framed(ui, |ui| {
        if stopped {
            ui.colored_label(ui.visuals().error_fg_color, STOPPED);
        } else {
            ui.spinner();
        }
    });
}

pub const STOPPED: &str = "The preview stopped working. Reopen the recording.";
