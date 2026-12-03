//! The home screen: recent recordings and a folder picker.

use std::path::PathBuf;

use eframe::egui::{self, Align, Layout, RichText};
use instruo_app::recent::{Recent, fmt_minute, recent_sessions, sessions_root};

/// Most recordings listed.
const LIMIT: usize = 50;

pub struct Home {
    recent: Vec<Recent>,
    /// Why the last recording could not be opened.
    error: Option<String>,
    tz: jiff::tz::TimeZone,
}

impl Home {
    pub fn new(error: Option<String>) -> Self {
        Home {
            recent: sessions_root()
                .map(|root| recent_sessions(&root, LIMIT))
                .unwrap_or_default(),
            error,
            tz: jiff::tz::TimeZone::system(),
        }
    }

    /// Draws the screen; returns the recording folder to open, if chosen.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let mut open = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.set_max_width(800.0);
            ui.horizontal(|ui| {
                ui.heading("Your recordings");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Open a folder…").clicked() {
                        open = rfd::FileDialog::new().pick_folder();
                    }
                });
            });
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.0);
            if self.recent.is_empty() {
                ui.label("No recordings yet. Record one with: instruo record");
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
                        open = Some(recent.dir.clone());
                    }
                }
            });
        });
        open
    }
}
