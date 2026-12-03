//! The home screen: a Record button, recent recordings and a folder picker.

use std::path::PathBuf;

use eframe::egui::{self, Align, Key, Layout, RichText};
use instruo_app::{
    recent::{Recent, fmt_minute, recent_sessions, sessions_root},
    recording::title_or_untitled,
};

/// Most recordings listed.
const LIMIT: usize = 50;

/// What the user chose on the home screen.
pub enum Action {
    /// Open the editor on this recording folder.
    Open(PathBuf),
    /// Start recording under this title.
    Record(String),
}

pub struct Home {
    recent: Vec<Recent>,
    /// Typed into the title field.
    title: String,
    /// Why the last recording could not be opened or made; shown in red.
    error: Option<String>,
    /// A plain message, e.g. that a recording had no steps.
    notice: Option<String>,
    tz: jiff::tz::TimeZone,
}

impl Home {
    pub fn new(error: Option<String>) -> Self {
        Home {
            recent: sessions_root()
                .map(|root| recent_sessions(&root, LIMIT))
                .unwrap_or_default(),
            title: String::new(),
            error,
            notice: None,
            tz: jiff::tz::TimeZone::system(),
        }
    }

    pub fn with_notice(notice: String) -> Self {
        Home {
            notice: Some(notice),
            ..Home::new(None)
        }
    }

    /// Draws the screen; returns what the user chose, if anything.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.set_max_width(800.0);
            ui.horizontal(|ui| {
                let record_size = egui::vec2(120.0, 36.0);
                let field = ui.add_sized(
                    [
                        ui.available_width() - record_size.x - ui.spacing().item_spacing.x,
                        record_size.y,
                    ],
                    egui::TextEdit::singleline(&mut self.title).hint_text(
                        "What are you documenting? (for example: Register a new supplier)",
                    ),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let record = ui.add_sized(
                    record_size,
                    egui::Button::new(RichText::new("Record").size(18.0).strong()),
                );
                if record.clicked() || entered {
                    action = Some(Action::Record(title_or_untitled(&self.title)));
                }
            });
            ui.label(
                RichText::new(
                    "Instruo records your clicks and takes screenshots. It does not record \
                     what you type with the keyboard, except the final text of fields you \
                     click into, and never passwords.",
                )
                .weak(),
            );
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(notice) = &self.notice {
                ui.label(notice);
            }
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.heading("Your recordings");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Open a folder…").clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        action = Some(Action::Open(dir));
                    }
                });
            });
            ui.add_space(8.0);
            if self.recent.is_empty() {
                ui.label("No recordings yet.");
                return;
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                for recent in &self.recent {
                    let clicked = super::row(ui, 48.0, false, |ui, _| {
                        ui.add(
                            egui::Label::new(RichText::new(&recent.title).strong())
                                .truncate()
                                .selectable(false),
                        );
                        let mut meta = format!(
                            "{}   {} steps",
                            fmt_minute(recent.started_at, &self.tz),
                            recent.steps
                        );
                        if recent.edited {
                            meta.push_str(" · edited");
                        }
                        ui.add(egui::Label::new(RichText::new(meta).weak()).selectable(false));
                    })
                    .clicked();
                    if clicked {
                        action = Some(Action::Open(recent.dir.clone()));
                    }
                }
            });
        });
        action
    }
}
