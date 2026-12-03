//! The editor screen: toolbar and banners, the step list on the left and the
//! selected step on the right. Every change goes through [`Doc`].

use eframe::egui::{self, Align, Key, Layout, Modifiers, RichText, TextEdit, Ui, UiBuilder};
use instruo_app::doc::{Doc, Row};
use instruo_core::text::parse_markdown_bold;

const ROW_HEIGHT: f32 = 28.0;
const ADD_WIDTH: f32 = 120.0;

pub struct Editor {
    pub doc: Doc,
    /// The selected entry; never a deleted one.
    selected: Option<usize>,
    /// The text box contents for `selected`.
    text: String,
    /// The `(entry, doc version)` `text` was loaded from.
    text_from: Option<(usize, u64)>,
    focus_text: bool,
    confirm_reset: bool,
}

impl Editor {
    pub fn new(doc: Doc) -> Self {
        let selected = doc.rows().iter().find(|r| !r.deleted).map(|r| r.entry);
        Editor {
            doc,
            selected,
            text: String::new(),
            text_from: None,
            focus_text: false,
            confirm_reset: false,
        }
    }

    /// Draws the screen; returns true to go back to the recordings.
    pub fn ui(&mut self, ui: &mut Ui) -> bool {
        self.shortcuts(ui.ctx());
        let rows = self.doc.rows();
        self.keep_selection_valid(&rows);
        self.sync_text();

        let back = self.top_bar(ui);
        egui::Panel::left("steps")
            .resizable(true)
            .default_size(420.0)
            .min_size(280.0)
            .show(ui, |ui| self.step_list(ui, &rows));
        egui::CentralPanel::default().show(ui, |ui| self.selected_step(ui, &rows));
        self.reset_dialog(ui.ctx());
        if back {
            self.doc.commit_pending();
        }
        back
    }

    fn editable(&self) -> bool {
        self.doc.read_only.is_none()
    }

    /// Ctrl+Z / Ctrl+Y act on the document unless a text box has focus (it
    /// then handles them itself).
    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.confirm_reset {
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

    /// Undoing an add or a reset can remove or shift entries; keep the
    /// selection on an entry that exists and is not deleted.
    fn keep_selection_valid(&mut self, rows: &[Row]) {
        if let Some(entry) = self.selected
            && rows.get(entry).is_none_or(|r| r.deleted)
        {
            self.selected = nearest_selectable(rows, entry);
        }
    }

    /// Reloads the text box when the selection or the document changed.
    fn sync_text(&mut self) {
        let Some(entry) = self.selected else {
            self.text_from = None;
            return;
        };
        let from = (entry, self.doc.version());
        if self.text_from != Some(from) {
            self.text = self.doc.sentence(entry).unwrap_or_default();
            self.text_from = Some(from);
        }
    }

    fn select(&mut self, entry: usize) {
        if self.selected != Some(entry) {
            self.doc.commit_pending();
            self.selected = Some(entry);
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
                    // Filled in by later work.
                    ui.add_enabled(false, egui::Button::new("Export"));
                    ui.add_enabled(false, egui::Button::new("Details"));
                });
            });
            if let Some(reason) = &self.doc.read_only {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "This recording's edits.json could not be read, so it is open \
                         read-only: {reason}"
                    ),
                );
            }
            if let Some(error) = &self.doc.save_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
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
            Some(n) => {
                let sentence = if selected {
                    self.text.clone()
                } else {
                    self.doc.sentence(entry).unwrap_or_default()
                };
                RichText::new(format!("{n}  {}", one_line(&sentence)))
            }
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

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let can_reset = self.editable() && self.doc.has_text_override(entry);
            if ui
                .add_enabled(can_reset, egui::Button::new("Reset text"))
                .clicked()
            {
                self.doc.set_text(entry, None);
            }
            if ui
                .add_enabled(self.editable(), egui::Button::new("Delete step"))
                .clicked()
                && self.doc.delete(entry)
            {
                self.selected = nearest_selectable(&self.doc.rows(), entry);
            }
        });

        ui.add_space(12.0);
        // The screenshot preview goes here.
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_size(egui::vec2(ui.available_width(), 240.0));
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Preview coming…").weak());
            });
        });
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

/// A sentence's visible text on one line (bold markers and escapes removed).
fn one_line(markdown: &str) -> String {
    parse_markdown_bold(markdown)
        .iter()
        .map(|r| r.text.as_str())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
