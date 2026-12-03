//! The editor screen: toolbar and banners, the step list on the left and the
//! selected step on the right. Every change goes through [`Doc`].

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{self, Align, Key, Layout, Modifiers, RichText, TextEdit, Ui, UiBuilder};
use instruo_app::doc::{
    CHANGED_ELSEWHERE, Doc, EntryKey, Row, drawn_boxes_for_file, edited_index, entry_key,
    find_entry, redacted_sentences,
};

use super::{
    canvas::{Action, Canvas},
    details::Details,
    export::ExportUi,
    ocr::OcrStatus,
    one_line,
    preview::{self, Outcome, Previews, framed, waiting},
};

const CAPTION: &str = "Drag to black out an area. Click a box you drew to remove it.";

const ROW_HEIGHT: f32 = 28.0;
const ADD_WIDTH: f32 = 120.0;
/// Typed text is saved (as one undo step) once no key was typed for this long.
const TYPING_IDLE: Duration = Duration::from_secs(1);

pub struct Editor {
    pub doc: Doc,
    /// The selected entry; never a deleted one. Set through `set_selected`.
    selected: Option<usize>,
    /// The step `selected` shows, so that it stays selected when undo,
    /// redo or a reset move it to another index.
    selected_key: Option<EntryKey>,
    /// The doc version `selected` was last checked against.
    selected_at: u64,
    /// The text box contents for `selected`.
    text: String,
    /// The `(entry, doc version)` `text` was loaded from.
    text_from: Option<(usize, u64)>,
    focus_text: bool,
    /// Each entry's sentence as exported (redacted), and the doc version it
    /// was computed for.
    redacted: Option<(u64, Vec<Option<String>>)>,
    confirm_reset: bool,
    details: Option<Details>,
    export: ExportUi,
    ocr: OcrStatus,
    previews: Previews,
    canvas: Canvas,
}

impl Editor {
    /// Opens the editor on `doc` and starts checking its screenshots.
    pub fn new(doc: Doc, ctx: &egui::Context) -> Self {
        let selected = doc.rows().iter().find(|r| !r.deleted).map(|r| r.entry);
        let ocr = OcrStatus::start(ctx.clone(), doc.session_dir.clone(), &doc.raw);
        let previews = Previews::new(
            ctx.clone(),
            doc.session_dir.clone(),
            Arc::new(doc.raw.clone()),
            ocr.cache.clone(),
        );
        let selected_key = selected.and_then(|e| entry_key(&doc.edits, e));
        let selected_at = doc.version();
        Editor {
            doc,
            selected,
            selected_key,
            selected_at,
            text: String::new(),
            text_from: None,
            focus_text: false,
            redacted: None,
            confirm_reset: false,
            details: None,
            export: ExportUi::default(),
            ocr,
            previews,
            canvas: Canvas::default(),
        }
    }

    /// Draws the screen; returns true to go back to the recordings.
    pub fn ui(&mut self, ui: &mut Ui) -> bool {
        self.ocr.poll();
        self.shortcuts(ui.ctx());
        // Saves what was typed once typing pauses, so a crash loses at most
        // the last second. The text box keeps its contents and cursor: the
        // committed text equals what it holds (see `sync_text`).
        self.doc.commit_pending_if_idle(Instant::now(), TYPING_IDLE);
        let rows = self.doc.rows();
        self.follow_selection(&rows);
        self.sync_text();
        self.sync_redacted();
        let version_at_start = self.doc.version();

        let back = self.top_bar(ui);
        egui::Panel::left("steps")
            .resizable(true)
            .default_size(420.0)
            .min_size(280.0)
            .show(ui, |ui| self.step_list(ui, &rows));
        egui::CentralPanel::default().show(ui, |ui| self.selected_step(ui, &rows));
        self.reset_dialog(ui.ctx());
        if let Some(details) = &mut self.details
            && !details.show(ui.ctx(), &mut self.doc)
        {
            self.details = None;
        }
        self.export.show(ui.ctx(), &mut self.doc, &self.ocr);
        // Rows drawn earlier in this frame used the sentences from before a
        // change made later in it (e.g. a term saved in Details): draw again.
        if self.doc.version() != version_at_start {
            ui.ctx().request_repaint();
        }
        // Come back when typing has paused long enough, even without input.
        if let Some(left) = self.doc.pending_idle_remaining(Instant::now(), TYPING_IDLE) {
            ui.ctx().request_repaint_after(left);
        }
        if back {
            self.doc.commit_pending();
        }
        back
    }

    /// Called when the window closes: keeps what was typed in the Details
    /// window and the text box.
    pub fn on_exit(&mut self) {
        if let Some(details) = &self.details {
            details.save_if_changed(&mut self.doc);
        }
        self.doc.flush_pending();
    }

    fn editable(&self) -> bool {
        self.doc.read_only.is_none()
    }

    /// Ctrl+Z / Ctrl+Y act on the document unless a text box has focus (it
    /// then handles them itself).
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let dialog = self.confirm_reset || self.details.is_some() || self.export.is_open();
        if ctx.egui_wants_keyboard_input() || dialog {
            return;
        }
        // Ctrl+Shift+Z first: plain Ctrl+Z would also match it.
        let (undo, redo) = ctx.input_mut(|i| {
            let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                || i.consume_key(Modifiers::COMMAND, Key::Y);
            (i.consume_key(Modifiers::COMMAND, Key::Z), redo)
        });
        if undo {
            self.doc.undo();
        }
        if redo {
            self.doc.redo();
        }
    }

    /// Undo, redo or a reset can insert, remove or shift entries: keep the
    /// selection on the same step, wherever it now is. If that step is gone
    /// or deleted, select the nearest one that is not.
    fn follow_selection(&mut self, rows: &[Row]) {
        let selectable = |i: usize| rows.get(i).is_some_and(|r| !r.deleted);
        if self.doc.version() != self.selected_at {
            let found = self
                .selected_key
                .as_ref()
                .and_then(|k| find_entry(&self.doc.edits, k));
            self.selected = match (found, self.selected) {
                (Some(i), _) if selectable(i) => Some(i),
                (Some(i), _) => nearest_selectable(rows, i),
                (None, Some(old)) if selectable(old) => Some(old),
                (None, Some(old)) => nearest_selectable(rows, old),
                (None, None) => rows.iter().find(|r| !r.deleted).map(|r| r.entry),
            };
        }
        if let Some(entry) = self.selected
            && !selectable(entry)
        {
            self.selected = nearest_selectable(rows, entry);
        }
        self.set_selected(self.selected);
    }

    /// Selects `entry` and remembers which step it is.
    fn set_selected(&mut self, entry: Option<usize>) {
        self.selected = entry;
        self.selected_key = entry.and_then(|e| entry_key(&self.doc.edits, e));
        self.selected_at = self.doc.version();
    }

    /// Reloads the text box when the selection or the document changed.
    /// Text equal to what the box holds is not put back, so committing what
    /// is being typed never disturbs the box.
    fn sync_text(&mut self) {
        let Some(entry) = self.selected else {
            self.text_from = None;
            return;
        };
        let from = (entry, self.doc.version());
        if self.text_from != Some(from) {
            let text = self.doc.sentence(entry).unwrap_or_default();
            if text != self.text {
                self.text = text;
            }
            self.text_from = Some(from);
        }
    }

    /// Recomputes the redacted sentences when the document changed.
    fn sync_redacted(&mut self) {
        let version = self.doc.version();
        if self.redacted.as_ref().is_none_or(|(v, _)| *v != version) {
            self.redacted = Some((version, redacted_sentences(&self.doc)));
        }
    }

    /// `entry`'s sentence as the export writes it (redacted), on one line.
    fn exported_sentence(&self, entry: usize) -> Option<String> {
        let (_, sentences) = self.redacted.as_ref()?;
        sentences.get(entry)?.as_deref().map(one_line)
    }

    fn select(&mut self, entry: usize) {
        if self.selected != Some(entry) {
            self.doc.commit_pending();
            self.set_selected(Some(entry));
        }
    }

    fn top_bar(&mut self, ui: &mut Ui) -> bool {
        let mut back = false;
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                back = ui.button("← Recordings").clicked();
                ui.separator();
                if ui
                    .add_enabled(self.doc.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.doc.undo();
                }
                if ui
                    .add_enabled(self.doc.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.doc.redo();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button("⋯", |ui| {
                        if ui
                            .add_enabled(self.editable(), egui::Button::new("Reset to recording"))
                            .clicked()
                        {
                            self.confirm_reset = true;
                            ui.close();
                        }
                    });
                    self.export.menu(ui, &mut self.doc, &self.ocr);
                    if ui.button("Details").clicked() {
                        self.doc.commit_pending();
                        self.details = Some(Details::new(&self.doc));
                    }
                });
            });
            if let Some(reason) = &self.doc.read_only {
                let text = if reason == CHANGED_ELSEWHERE {
                    reason.clone()
                } else {
                    format!(
                        "This recording's edits.json could not be read, so it is open \
                         read-only: {reason}"
                    )
                };
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            if let Some(error) = &self.doc.save_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            self.ocr.banner(ui);
            ui.add_space(4.0);
        });
        back
    }

    fn step_list(&mut self, ui: &mut Ui, rows: &[Row]) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in rows {
                if row.deleted {
                    self.deleted_row(ui, row.entry);
                } else {
                    self.step_row(ui, row);
                }
            }
        });
    }

    fn deleted_row(&mut self, ui: &mut Ui, entry: usize) {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), ROW_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Deleted ·").weak());
                if ui
                    .add_enabled(self.editable(), egui::Link::new("Restore"))
                    .clicked()
                    && self.doc.restore(entry)
                {
                    self.select(entry);
                }
            },
        );
    }

    fn step_row(&mut self, ui: &mut Ui, row: &Row) {
        let entry = row.entry;
        let selected = self.selected == Some(entry);
        let label = match row.number {
            // As exported: redacted, the way the export writes it. Text
            // being typed shows here once it is committed.
            Some(n) => RichText::new(format!(
                "{n}  {}",
                self.exported_sentence(entry).unwrap_or_default()
            )),
            None => RichText::new("New step — type its text").italics().weak(),
        };
        let can_add = row.number.is_some() && self.editable();
        let mut add = false;
        let clicked = super::row(ui, ROW_HEIGHT, selected, |ui, hovered| {
            let rect = ui.max_rect();
            let show_add = can_add && hovered;
            let mut text_rect = rect;
            if show_add {
                text_rect.max.x -= ADD_WIDTH;
                let mut right = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::right_to_left(Align::Center)),
                );
                add = right.small_button("+ Add step here").clicked();
            }
            let mut left = ui.new_child(
                UiBuilder::new()
                    .max_rect(text_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            left.add(egui::Label::new(label).truncate().selectable(false));
        })
        .clicked();
        if add {
            let from = self.doc.screenshot_source(entry);
            if let Some(new) = self.doc.add_after(entry, String::new(), from) {
                self.select(new);
                self.focus_text = true;
            }
        } else if clicked {
            self.select(entry);
        }
    }

    fn selected_step(&mut self, ui: &mut Ui, rows: &[Row]) {
        let Some(entry) = self.selected else {
            ui.label(RichText::new("No step selected.").weak());
            return;
        };
        let heading = match rows.get(entry).and_then(|r| r.number) {
            Some(n) => format!("Step {n}"),
            None => "New step".to_string(),
        };
        ui.heading(heading);
        ui.add_space(4.0);

        let id = ui.make_persistent_id(("sentence", entry));
        let focused = ui.memory(|m| m.has_focus(id));
        let ctrl_enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let response = ui.add_enabled(
            self.editable(),
            TextEdit::multiline(&mut self.text)
                .id(id)
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus_text) {
            response.request_focus();
        }
        if response.changed() {
            self.doc.set_pending_text(entry, self.text.clone());
        }
        if response.lost_focus() || ctrl_enter {
            self.doc.commit_pending();
        }
        if ctrl_enter {
            response.surrender_focus();
        }
        // The box holds the text as typed; say when the export differs.
        if let (Some(exported), Some(typed)) =
            (self.exported_sentence(entry), self.doc.sentence(entry))
            && exported != one_line(&typed)
        {
            ui.label(RichText::new(format!("In the document: {exported}")).weak());
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // Also while typing: `set_text` commits the typing first.
            if ui
                .add_enabled(
                    self.doc.can_reset_text(entry),
                    egui::Button::new("Reset text"),
                )
                .clicked()
            {
                self.doc.set_text(entry, None);
            }
            if ui
                .add_enabled(self.editable(), egui::Button::new("Delete step"))
                .clicked()
                && self.doc.delete(entry)
            {
                let next = nearest_selectable(&self.doc.rows(), entry);
                self.set_selected(next);
            }
        });

        ui.add_space(12.0);
        self.preview(ui, entry);
    }

    /// The step as it will be exported. Steps exported without an image
    /// (no screenshot, or not shown) get no image area.
    fn preview(&mut self, ui: &mut Ui, entry: usize) {
        let Some(step) = self.doc.edits.steps.get(entry) else {
            return;
        };
        let source = step.source.clone();
        let Some(file) = self
            .doc
            .screenshot_source(entry)
            .and_then(|i| self.doc.raw.steps[i].screenshot.as_ref())
            .map(|s| s.file.clone())
        else {
            return;
        };
        if edited_index(&self.doc.edits, entry).is_none() {
            return;
        }
        // Every box drawn on this screenshot, also from other steps showing
        // it (deleted ones included): the export blacks them all out here.
        let drawn = drawn_boxes_for_file(&self.doc.edits, &self.doc.raw, &file);
        let want = preview::Key {
            version: self.doc.version(),
            ocr_generation: self.ocr.generation,
            entry,
        };
        self.previews
            .update(ui.ctx(), want, source, &self.doc.edits);
        let editable = self.editable();
        let checking = self.ocr.running();
        let stopped = self.previews.stopped();
        let mut action = None;
        match self.previews.get(want) {
            Some((p, current)) => match &p.outcome {
                // A screenshot without OCR result is shown only once the
                // check is over (it failed): then the export has no text
                // masks for it either. An older one is never shown.
                Outcome::Image { unscanned, .. } if *unscanned && (checking || !current) => {
                    waiting(ui, stopped && !current);
                }
                Outcome::Image {
                    rendered, texture, ..
                } => {
                    let rects: Vec<_> = drawn.iter().map(|&(_, _, r)| r).collect();
                    action = self
                        .canvas
                        .show(ui, rendered, texture, &rects, editable, !current);
                    if stopped && !current {
                        ui.colored_label(ui.visuals().error_fg_color, preview::STOPPED);
                    }
                    if editable {
                        ui.add_space(4.0);
                        ui.label(RichText::new(CAPTION).weak());
                    }
                }
                Outcome::Missing => framed(ui, |ui| {
                    ui.label(RichText::new("Screenshot missing").weak());
                }),
                Outcome::NoImage => {}
                Outcome::Failed(e) => {
                    let text = format!("This screenshot can't be shown: {e}");
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
            },
            None => waiting(ui, stopped),
        }
        match action {
            Some(Action::Add(rect)) => {
                self.doc.add_box(entry, rect);
            }
            Some(Action::Remove(i)) => {
                if let Some(&(owner, index, _)) = drawn.get(i) {
                    self.doc.remove_box(owner, index);
                }
            }
            None => {}
        }
    }

    fn reset_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_reset {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("confirm-reset")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label("Discard all edits and go back to the recording as it was recorded?");
            ui.add_space(8.0);
            let mut choice = None;
            ui.horizontal(|ui| {
                if ui.button("Discard edits").clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(false);
                }
            });
            choice
        });
        match modal.inner {
            Some(true) => {
                self.doc.reset_to_recording();
                self.confirm_reset = false;
            }
            Some(false) => self.confirm_reset = false,
            None if modal.should_close() => self.confirm_reset = false,
            None => {}
        }
    }
}

/// The first entry after `entry` that is not deleted, else the last one
/// before it.
fn nearest_selectable(rows: &[Row], entry: usize) -> Option<usize> {
    rows.iter()
        .skip(entry + 1)
        .find(|r| !r.deleted)
        .or_else(|| {
            rows.iter()
                .take(entry.min(rows.len()))
                .rev()
                .find(|r| !r.deleted)
        })
        .map(|r| r.entry)
}
