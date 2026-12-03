//! The `edits.json` file: user edits layered over a recording. The recording
//! (`session.json` and screenshots) is never modified; edits are applied on
//! top of it when the steps are shown or exported.

use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::{Rect, Session};

/// File name of the edits file inside a session directory.
pub const EDITS_FILE: &str = "edits.json";

/// Current on-disk format version of `edits.json`.
pub const EDITS_FORMAT_VERSION: u32 = 1;

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edits {
    pub format_version: u32,
    /// Steps in display order.
    pub steps: Vec<StepEntry>,
    #[serde(default)]
    pub document: DocumentInfo,
    #[serde(default)]
    pub redaction: RedactionSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepEntry {
    #[serde(flatten)]
    pub source: StepSource,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
    /// Replaces the generated sentence. For an added step this is the sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redact_boxes: Vec<Rect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepSource {
    /// Index into the session's recorded steps.
    Recorded(usize),
    /// A step the user added, optionally reusing a recorded step's screenshot.
    Added { screenshot_from: Option<usize> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DocumentInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc_number: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prerequisites: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RedactionSettings {
    #[serde(default)]
    pub always_black_out: Vec<String>,
}

impl Edits {
    /// The recording as recorded: every step in order, nothing changed.
    pub fn for_session(session: &Session) -> Edits {
        Edits {
            format_version: EDITS_FORMAT_VERSION,
            steps: (0..session.steps.len())
                .map(|i| StepEntry {
                    source: StepSource::Recorded(i),
                    deleted: false,
                    text: None,
                    redact_boxes: Vec::new(),
                })
                .collect(),
            document: DocumentInfo::default(),
            redaction: RedactionSettings::default(),
        }
    }

    /// Loads `edits.json`, or the as-recorded edits if the file is missing.
    /// An unreadable, corrupt or newer-version file is an error.
    pub fn load(session_dir: &Path, session: &Session) -> io::Result<Edits> {
        let json = match fs::read_to_string(session_dir.join(EDITS_FILE)) {
            Ok(json) => json,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::for_session(session)),
            Err(e) => return Err(e),
        };
        let edits: Edits = serde_json::from_str(&json).map_err(io::Error::other)?;
        if edits.format_version > EDITS_FORMAT_VERSION {
            return Err(io::Error::other(format!(
                "edits format v{} is newer than supported v{EDITS_FORMAT_VERSION}",
                edits.format_version
            )));
        }
        Ok(edits)
    }

    pub fn save(&self, session_dir: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        // Write-then-rename so a crash never leaves a truncated file.
        let tmp = session_dir.join(format!("{EDITS_FILE}.tmp"));
        fs::write(&tmp, json)?;
        fs::rename(tmp, session_dir.join(EDITS_FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, MouseButton, Point, Timestamp, WindowInfo};
    use serde_json::json;
    use std::fs;

    fn session3() -> Session {
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        for i in 0..3 {
            s.steps.push(crate::Step {
                at_ms: i * 100,
                action: Action::Click {
                    button: MouseButton::Left,
                },
                point: Some(Point { x: 1, y: 1 }),
                element: None,
                window: WindowInfo::default(),
                screenshot: None,
                text: None,
                manual_redactions: Vec::new(),
            });
        }
        s
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("instruo-edits-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(source: StepSource) -> StepEntry {
        StepEntry {
            source,
            deleted: false,
            text: None,
            redact_boxes: vec![],
        }
    }

    #[test]
    fn missing_file_means_as_recorded() {
        let dir = temp("missing");
        let e = Edits::load(&dir, &session3()).unwrap();
        let sources: Vec<_> = e.steps.iter().map(|s| s.source.clone()).collect();
        assert_eq!(
            sources,
            [
                StepSource::Recorded(0),
                StepSource::Recorded(1),
                StepSource::Recorded(2)
            ]
        );
        assert!(e.steps.iter().all(|s| !s.deleted));
        assert_eq!(e.document, DocumentInfo::default());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = temp("roundtrip");
        let session = session3();
        let mut e = Edits::for_session(&session);
        e.steps[0].deleted = true;
        e.steps[1].text = Some("Click Save".into());
        e.steps[2].redact_boxes.push(Rect {
            left: 1,
            top: 2,
            right: 3,
            bottom: 4,
        });
        e.steps.push(StepEntry {
            text: Some("Press Tab".into()),
            ..entry(StepSource::Added {
                screenshot_from: Some(1),
            })
        });
        e.document.title = Some("My SOP".into());
        e.redaction.always_black_out.push("ACME".into());
        e.save(&dir).unwrap();
        assert_eq!(Edits::load(&dir, &session).unwrap(), e);
        assert!(!dir.join("edits.json.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn json_shape_is_stable() {
        let deleted = StepEntry {
            deleted: true,
            ..entry(StepSource::Recorded(2))
        };
        assert_eq!(
            serde_json::to_value(deleted).unwrap(),
            json!({"recorded": 2, "deleted": true})
        );
        let added = StepEntry {
            text: Some("Press Tab".into()),
            ..entry(StepSource::Added {
                screenshot_from: None,
            })
        };
        assert_eq!(
            serde_json::to_value(added).unwrap(),
            json!({"added": {"screenshot_from": null}, "text": "Press Tab"})
        );
    }

    #[test]
    fn newer_version_is_refused() {
        let dir = temp("newer");
        fs::write(dir.join(EDITS_FILE), r#"{"format_version":2,"steps":[]}"#).unwrap();
        let err = Edits::load(&dir, &session3()).unwrap_err();
        assert!(err.to_string().contains("newer than supported"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let dir = temp("corrupt");
        fs::write(dir.join(EDITS_FILE), "{").unwrap();
        assert!(Edits::load(&dir, &session3()).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
