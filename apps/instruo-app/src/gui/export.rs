//! Export: the Export menu, the file or folder dialog, the export job on a
//! worker thread and its result. The job is [`export_edited`], the same
//! path `instruo export` takes.

use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    sync::mpsc::{Receiver, channel},
    thread,
};

use eframe::egui::{self, Ui};
use instruo_app::{
    doc::Doc,
    export_job::{ExportFormat, Unscanned, export_edited},
};

use super::ocr::{OcrStatus, ScanState};

const ALLOW_UNSCANNED: &str = "Export without scanning screenshots (I have checked them myself)";

enum Stage {
    /// Some screenshots are not checked yet: export waits for the checkbox
    /// or for the check to finish. `out` is kept for a retry.
    Confirm {
        format: ExportFormat,
        allow: bool,
        /// The last export found unchecked screenshots although the check
        /// had finished.
        unscanned: bool,
        out: Option<PathBuf>,
        error: Option<String>,
    },
    Running {
        format: ExportFormat,
        out: PathBuf,
        allow: bool,
        result: Receiver<Result<PathBuf, (String, bool)>>,
    },
    Done {
        path: PathBuf,
        /// Explorer could not be started for Open or Show in folder.
        error: Option<String>,
    },
    Failed(String),
}

/// The export dialog, when one is open.
#[derive(Default)]
pub struct ExportUi {
    stage: Option<Stage>,
}

impl ExportUi {
    pub fn is_open(&self) -> bool {
        self.stage.is_some()
    }

    /// The toolbar's Export menu.
    pub fn menu(&mut self, ui: &mut Ui, doc: &mut Doc, ocr: &OcrStatus) {
        let enabled = doc.read_only.is_none() && self.stage.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            ui.menu_button("Export", |ui| {
                let mut format = None;
                if ui.button("Word document (.docx)").clicked() {
                    format = Some(ExportFormat::Word);
                }
                if ui.button("Markdown").clicked() {
                    format = Some(ExportFormat::Markdown);
                }
                if let Some(format) = format {
                    ui.close();
                    self.start(ui.ctx(), format, doc, ocr);
                }
            });
        });
    }

    fn start(&mut self, ctx: &egui::Context, format: ExportFormat, doc: &mut Doc, ocr: &OcrStatus) {
        self.stage = if ocr.scan_state() == ScanState::Finished {
            pick(format, doc).map(|out| run(ctx, format, out, false, doc, ocr))
        } else {
            Some(Stage::Confirm {
                format,
                allow: false,
                unscanned: false,
                out: None,
                error: None,
            })
        };
    }

    /// Draws the open dialog, if any.
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, ocr: &OcrStatus) {
        let Some(stage) = &mut self.stage else {
            return;
        };
        // Takes the job's result.
        if let Stage::Running {
            format,
            out,
            allow,
            result,
        } = stage
        {
            match result.try_recv() {
                Ok(Ok(path)) => *stage = Stage::Done { path, error: None },
                Ok(Err((error, true))) => {
                    *stage = Stage::Confirm {
                        format: *format,
                        allow: *allow,
                        unscanned: true,
                        out: Some(out.clone()),
                        error: Some(error),
                    }
                }
                Ok(Err((error, false))) => *stage = Stage::Failed(error),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    *stage = Stage::Failed("The export stopped unexpectedly.".into());
                }
            }
        }
        let mut next: Option<Option<Stage>> = None;
        let modal = egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            match stage {
                Stage::Confirm {
                    format,
                    allow,
                    unscanned,
                    out,
                    error,
                } => {
                    let state = ocr.scan_state();
                    if *unscanned || state != ScanState::Finished {
                        let why = match state {
                            ScanState::Running => {
                                "Screenshots are still being checked for sensitive text."
                            }
                            _ => "Some screenshots could not be checked for sensitive text.",
                        };
                        ui.label(why);
                        ui.add_space(4.0);
                        ui.checkbox(allow, ALLOW_UNSCANNED);
                    }
                    if let Some(error) = error {
                        ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                    }
                    let ready = *allow || (state == ScanState::Finished && !*unscanned);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(ready, egui::Button::new("Export")).clicked() {
                            let format = *format;
                            let allow = *allow;
                            next = Some(
                                out.clone()
                                    .or_else(|| pick(format, doc))
                                    .map(|out| run(ui.ctx(), format, out, allow, doc, ocr)),
                            );
                        }
                        if ui.button("Cancel").clicked() {
                            next = Some(None);
                        }
                    });
                }
                Stage::Running { .. } => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Exporting…");
                    });
                }
                Stage::Done { path, error } => {
                    ui.label(format!("Exported to {}", path.display()));
                    if let Some(error) = error {
                        ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        // Only a failure to start explorer.exe is reported:
                        // it exits with 1 even on success.
                        let mut spawned = None;
                        if ui.button("Open").clicked() {
                            spawned = Some(Command::new("explorer").arg(&*path).spawn());
                        }
                        if ui.button("Show in folder").clicked() {
                            // Explorer parses its own command line: the
                            // quotes keep a path with spaces or commas whole.
                            let select = format!("/select,\"{}\"", path.display());
                            spawned = Some(Command::new("explorer").raw_arg(select).spawn());
                        }
                        match spawned {
                            Some(Err(e)) => {
                                *error = Some(format!("Explorer can't be started: {e}"))
                            }
                            Some(Ok(_)) => *error = None,
                            None => {}
                        }
                        if ui.button("Close").clicked() {
                            next = Some(None);
                        }
                    });
                }
                Stage::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                    ui.add_space(8.0);
                    if ui.button("Close").clicked() {
                        next = Some(None);
                    }
                }
            }
        });
        let running = matches!(self.stage, Some(Stage::Running { .. }));
        if let Some(next) = next {
            self.stage = next;
        } else if modal.should_close() && !running {
            self.stage = None;
        }
    }
}

/// Asks where to export: a file for Word, a folder for Markdown. Both start
/// in the recording's folder.
fn pick(format: ExportFormat, doc: &Doc) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().set_directory(&doc.session_dir);
    match format {
        ExportFormat::Word => dialog
            .set_file_name("procedure.docx")
            .add_filter("Word document", &["docx"])
            .save_file(),
        ExportFormat::Markdown => dialog.pick_folder(),
    }
}

/// Starts exporting to `out` on a worker thread.
fn run(
    ctx: &egui::Context,
    format: ExportFormat,
    out: PathBuf,
    allow: bool,
    doc: &mut Doc,
    ocr: &OcrStatus,
) -> Stage {
    // Text being typed is part of the export.
    doc.commit_pending();
    let snapshot = doc.snapshot();
    let cache = ocr.snapshot();
    let (tx, result) = channel();
    let ctx = ctx.clone();
    let target = out.clone();
    thread::spawn(move || {
        let done = export_edited(
            &snapshot.session_dir,
            &snapshot,
            &cache,
            format,
            &target,
            allow,
        )
        .map_err(|e| (format!("{e:#}"), e.downcast_ref::<Unscanned>().is_some()));
        let _ = tx.send(done);
        ctx.request_repaint();
    });
    Stage::Running {
        format,
        out,
        allow,
        result,
    }
}
