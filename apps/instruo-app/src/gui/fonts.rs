//! Fonts come from Windows itself; none are bundled.

use std::{path::PathBuf, sync::Arc};

use eframe::egui::{FontData, FontDefinitions, FontFamily};

/// The UI font, first one found wins.
const UI_FONTS: [&str; 2] = ["segoeui.ttf", "arial.ttf"];
/// Fallback for symbols the UI font lacks (e.g. `⋯`, `←`), if present.
const SYMBOL_FONT: &str = "seguisym.ttf";
/// Fallbacks for Chinese (Microsoft YaHei), Japanese (Yu Gothic) and Korean
/// (Malgun Gothic) text, in this order, each if present. For a `.ttc`
/// collection the first face is used.
const CJK_FONTS: [&str; 3] = ["msyh.ttc", "YuGothM.ttc", "malgun.ttf"];

fn fonts_dir() -> PathBuf {
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(windir).join("Fonts")
}

/// Segoe UI (or Arial) for all text, with Segoe UI Symbol and the CJK fonts
/// as fallbacks.
/// `None` when no UI font can be read.
pub fn load() -> Option<FontDefinitions> {
    let dir = fonts_dir();
    let ui = UI_FONTS
        .iter()
        .find_map(|name| std::fs::read(dir.join(name)).ok())?;
    let mut defs = FontDefinitions::empty();
    let mut names = vec!["ui".to_string()];
    defs.font_data
        .insert("ui".into(), Arc::new(FontData::from_owned(ui)));
    if let Ok(symbols) = std::fs::read(dir.join(SYMBOL_FONT)) {
        defs.font_data
            .insert("symbols".into(), Arc::new(FontData::from_owned(symbols)));
        names.push("symbols".into());
    }
    for file in CJK_FONTS {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            let mut data = FontData::from_owned(bytes);
            data.index = 0;
            defs.font_data.insert(file.into(), Arc::new(data));
            names.push(file.into());
        }
    }
    defs.families
        .insert(FontFamily::Proportional, names.clone());
    defs.families.insert(FontFamily::Monospace, names);
    Some(defs)
}

/// Tells the user why the app cannot start. Shown before any window exists.
pub fn report_missing() {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Instruo")
        .set_description(
            "Instruo can't start because no font was found. It needs Segoe UI or Arial \
             in the Windows Fonts folder.",
        )
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}
