//! The Details window: the document fields and the "always black out"
//! terms. Save goes through [`Doc::set_details`] as one undo step.

use eframe::egui::{self, RichText, TextEdit, Ui};
use instruo_app::doc::Doc;
use instruo_core::edits::DocumentInfo;

const TERMS_HINT: &str =
    "Words or numbers to hide everywhere, such as a customer name. Not case-sensitive.";
const FIELD_WIDTH: f32 = 380.0;

/// The fields being edited; nothing reaches the document before Save.
pub struct Details {
    title: String,
    doc_number: String,
    revision: String,
    author: String,
    purpose: String,
    scope: String,
    prerequisites: String,
    /// One term per line.
    terms: String,
    /// What [`Self::to_details`] gave when the window opened.
    opened: (DocumentInfo, Vec<String>),
}

impl Details {
    pub fn new(doc: &Doc) -> Self {
        let info = &doc.edits.document;
        let mut details = Details {
            title: doc.title().to_string(),
            doc_number: info.doc_number.clone(),
            revision: info.revision.clone(),
            author: info.author.clone(),
            purpose: info.purpose.clone(),
            scope: info.scope.clone(),
            prerequisites: info.prerequisites.clone(),
            terms: doc.edits.redaction.always_black_out.join("\n"),
            opened: Default::default(),
        };
        details.opened = details.to_details(&doc.raw.title);
        details
    }

    /// Saves what was typed, as Save does, if anything was changed since
    /// the window opened. For when the app closes with the window open.
    /// Nothing is written for a read-only Doc (`set_details` refuses).
    pub fn save_if_changed(&self, doc: &mut Doc) {
        let (info, terms) = self.to_details(&doc.raw.title);
        if (&info, &terms) != (&self.opened.0, &self.opened.1) {
            doc.set_details(info, terms);
        }
    }

    /// Draws the window; returns false once it is closed with Save or
    /// Cancel. Escape and clicks outside do not close it: that would
    /// discard what was typed.
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc) -> bool {
        let editable = doc.read_only.is_none();
        let modal = egui::Modal::new(egui::Id::unique("details")).show(ctx, |ui| {
            ui.heading("Details");
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() - 160.0)
                .show(ui, |ui| {
                    ui.add_enabled_ui(editable, |ui| self.fields(ui));
                });
            ui.add_space(8.0);
            let mut choice = None;
            ui.horizontal(|ui| {
                if editable && ui.button("Save").clicked() {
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
                let (info, terms) = self.to_details(&doc.raw.title);
                doc.set_details(info, terms);
                false
            }
            Some(false) => false,
            None => true,
        }
    }

    fn fields(&mut self, ui: &mut Ui) {
        let line = |ui: &mut Ui, label: &str, value: &mut String| {
            ui.label(label);
            ui.add(TextEdit::singleline(value).desired_width(FIELD_WIDTH));
            ui.add_space(4.0);
        };
        let lines = |ui: &mut Ui, label: &str, value: &mut String| {
            ui.label(label);
            ui.add(
                TextEdit::multiline(value)
                    .desired_rows(3)
                    .desired_width(FIELD_WIDTH),
            );
            ui.add_space(4.0);
        };
        line(ui, "Title", &mut self.title);
        line(ui, "Document number", &mut self.doc_number);
        line(ui, "Revision", &mut self.revision);
        line(ui, "Author", &mut self.author);
        lines(ui, "Purpose", &mut self.purpose);
        lines(ui, "Scope", &mut self.scope);
        lines(ui, "Prerequisites", &mut self.prerequisites);
        ui.label("Always black out");
        ui.label(RichText::new(TERMS_HINT).weak());
        ui.add(
            TextEdit::multiline(&mut self.terms)
                .desired_rows(4)
                .desired_width(FIELD_WIDTH),
        );
    }

    /// The values to save. A title that is empty or equal to the recorded
    /// one is stored as none, so the recorded title is used.
    fn to_details(&self, recorded_title: &str) -> (DocumentInfo, Vec<String>) {
        let title = self.title.trim();
        let info = DocumentInfo {
            title: (!title.is_empty() && title != recorded_title).then(|| title.to_string()),
            doc_number: self.doc_number.trim().to_string(),
            revision: self.revision.trim().to_string(),
            author: self.author.trim().to_string(),
            purpose: self.purpose.trim().to_string(),
            scope: self.scope.trim().to_string(),
            prerequisites: self.prerequisites.trim().to_string(),
        };
        let terms = self
            .terms
            .lines()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect();
        (info, terms)
    }
}
