//! Exporters that turn a recorded session into documents.

pub mod docx;
pub mod markdown;
pub mod prepare;
pub mod render;

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub use docx::write_docx;
use instruo_core::Session;
pub use markdown::write_markdown;
pub use prepare::{DocOverrides, Prepared, prepare_export};
pub use render::RenderOptions;

/// Screenshots referenced by `session` that are not on disk, each listed
/// once. A recording that crashed can reference a screenshot that was still
/// queued for writing; exporters show those steps without an image, and
/// callers decide how to report it.
pub fn missing_screenshots(session_dir: &Path, session: &Session) -> Vec<PathBuf> {
    // Steps share files (text entry reuses the next click's screenshot).
    let files: BTreeSet<&str> = session
        .steps
        .iter()
        .filter_map(|s| s.screenshot.as_ref())
        .map(|s| s.file.as_str())
        .collect();
    files
        .into_iter()
        .map(|f| session_dir.join(f))
        .filter(|p| !p.exists())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use instruo_core::{Action, MouseButton, Point, Screenshot, Step, Timestamp, WindowInfo};

    fn step(file: Option<&str>) -> Step {
        Step {
            at_ms: 0,
            action: Action::Click {
                button: MouseButton::Left,
            },
            point: None,
            element: None,
            window: WindowInfo::default(),
            screenshot: file.map(|f| Screenshot {
                file: f.into(),
                origin: Point::default(),
                width: 1,
                height: 1,
            }),
            text: None,
            manual_redactions: Vec::new(),
        }
    }

    #[test]
    fn missing_screenshots_are_listed_once() {
        let dir =
            std::env::temp_dir().join(format!("instruo-export-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("here.png"), b"").unwrap();
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        s.steps = vec![
            step(Some("here.png")),
            step(Some("gone.png")),
            step(Some("gone.png")),
            step(None),
        ];
        assert_eq!(missing_screenshots(&dir, &s), vec![dir.join("gone.png")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Export settings. Empty document-control fields are rendered as
/// placeholders for the author to complete.
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    pub doc_number: String,
    pub revision: String,
    pub author: String,
    /// Text of the Purpose section; may span several lines. Empty leaves a
    /// placeholder in Word and omits the section from Markdown. Not redacted
    /// here: callers must redact it before building the options.
    pub purpose: String,
    /// Text of the Scope section. Same rules as `purpose`.
    pub scope: String,
    /// Text of the Prerequisites section. Same rules as `purpose`.
    pub prerequisites: String,
    pub render: RenderOptions,
}
