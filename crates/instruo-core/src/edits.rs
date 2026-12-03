//! The `edits.json` file: user edits layered over a recording. The recording
//! (`session.json` and screenshots) is never modified; edits are applied on
//! top of it when the steps are shown or exported.

use std::{collections::HashSet, fmt, fs, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::{Action, Rect, Session, Step};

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

impl StepEntry {
    /// Whether this entry becomes a step of the edited recording: it is not
    /// deleted, and an added step has text (a note without text would be an
    /// empty step).
    pub fn is_shown(&self) -> bool {
        !self.deleted
            && match self.source {
                StepSource::Recorded(_) => true,
                StepSource::Added { .. } => {
                    self.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                }
            }
    }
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

/// Why an `edits.json` cannot be applied to its recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditsError {
    /// A step index that the recording does not have.
    IndexOutOfRange { index: usize, steps: usize },
    /// The same recorded step listed twice.
    DuplicateIndex(usize),
    /// A recorded step that no entry lists (deleted entries still list
    /// theirs, so they keep their place and can be restored).
    MissingStep(usize),
}

impl fmt::Display for EditsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditsError::IndexOutOfRange { index, steps } => write!(
                f,
                "edits.json refers to step {index}, but the recording has {steps} steps"
            ),
            EditsError::DuplicateIndex(index) => {
                write!(f, "edits.json lists step {index} more than once")
            }
            EditsError::MissingStep(index) => {
                write!(f, "edits.json does not list step {index} of the recording")
            }
        }
    }
}

impl std::error::Error for EditsError {}

impl Edits {
    /// Checks that every step index points into `session` and that every
    /// recorded step is listed exactly once (deleted or not).
    pub fn validate(&self, session: &Session) -> Result<(), EditsError> {
        let steps = session.steps.len();
        let check = |index: usize| {
            if index < steps {
                Ok(())
            } else {
                Err(EditsError::IndexOutOfRange { index, steps })
            }
        };
        let mut seen = HashSet::new();
        for entry in &self.steps {
            match entry.source {
                StepSource::Recorded(i) => {
                    check(i)?;
                    if !seen.insert(i) {
                        return Err(EditsError::DuplicateIndex(i));
                    }
                }
                StepSource::Added {
                    screenshot_from: Some(i),
                } => check(i)?,
                StepSource::Added {
                    screenshot_from: None,
                } => {}
            }
        }
        match (0..steps).find(|i| !seen.contains(i)) {
            Some(i) => Err(EditsError::MissingStep(i)),
            None => Ok(()),
        }
    }
}

/// The recording with `edits` applied: deleted steps dropped, texts and
/// redaction boxes set, added steps inserted as notes (added steps without
/// text are left out). Output steps are the entries that
/// [`StepEntry::is_shown`], in order.
pub fn apply_edits(session: &Session, edits: &Edits) -> Result<Session, EditsError> {
    edits.validate(session)?;
    let mut out = session.clone();
    out.steps = Vec::with_capacity(edits.steps.len());
    for entry in edits.steps.iter().filter(|e| e.is_shown()) {
        let text = entry.text.clone().filter(|t| !t.trim().is_empty());
        let step = match entry.source {
            StepSource::Recorded(i) => Step {
                text,
                manual_redactions: entry.redact_boxes.clone(),
                ..session.steps[i].clone()
            },
            StepSource::Added { screenshot_from } => {
                let source = screenshot_from.map(|i| &session.steps[i]);
                Step {
                    at_ms: source.map_or(0, |s| s.at_ms),
                    action: Action::Note,
                    point: None,
                    element: None,
                    window: source
                        .map(|s| s.window.clone())
                        .or_else(|| out.steps.last().map(|s| s.window.clone()))
                        .unwrap_or_default(),
                    screenshot: source.and_then(|s| s.screenshot.clone()),
                    text,
                    manual_redactions: entry.redact_boxes.clone(),
                }
            }
        };
        out.steps.push(step);
    }
    if let Some(title) = edits
        .document
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        out.title = title.to_string();
    }
    Ok(out)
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

    fn session5() -> Session {
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        for (i, name) in ["A", "B", "C", "D", "E"].into_iter().enumerate() {
            s.steps.push(crate::Step {
                at_ms: i as u64 * 100,
                action: Action::Click {
                    button: MouseButton::Left,
                },
                point: Some(Point { x: 1, y: 1 }),
                element: None,
                window: WindowInfo {
                    title: name.into(),
                    ..WindowInfo::default()
                },
                screenshot: Some(crate::Screenshot {
                    file: format!("shots/{i}.png"),
                    origin: Point { x: 0, y: 0 },
                    width: 10,
                    height: 10,
                }),
                text: None,
                manual_redactions: Vec::new(),
            });
        }
        s
    }

    fn names(s: &Session) -> Vec<&str> {
        s.steps.iter().map(|s| s.window.title.as_str()).collect()
    }

    #[test]
    fn unchanged_edits_give_the_same_session() {
        let s = session5();
        assert_eq!(apply_edits(&s, &Edits::for_session(&s)), Ok(s.clone()));
    }

    #[test]
    fn deleted_steps_are_left_out() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.steps[1].deleted = true;
        e.steps[3].deleted = true;
        assert_eq!(names(&apply_edits(&s, &e).unwrap()), ["A", "C", "E"]);
    }

    #[test]
    fn added_step_borrows_screenshot_and_window() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.steps.insert(
            2,
            StepEntry {
                text: Some("Press **Tab**.".into()),
                ..entry(StepSource::Added {
                    screenshot_from: Some(1),
                })
            },
        );
        let out = apply_edits(&s, &e).unwrap();
        let step = &out.steps[2];
        assert_eq!(step.action, Action::Note);
        assert_eq!(step.screenshot.as_ref().unwrap().file, "shots/1.png");
        assert_eq!(step.window.title, "B");
        assert_eq!(step.text.as_deref(), Some("Press **Tab**."));
        assert_eq!(out.steps.len(), 6);
    }

    #[test]
    fn added_step_without_screenshot_takes_previous_window() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.steps.insert(
            2,
            StepEntry {
                text: Some("Wait for the page to load.".into()),
                ..entry(StepSource::Added {
                    screenshot_from: None,
                })
            },
        );
        let out = apply_edits(&s, &e).unwrap();
        assert_eq!(out.steps[2].screenshot, None);
        assert_eq!(out.steps[2].window, out.steps[1].window);
    }

    #[test]
    fn title_override_applies() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.document.title = Some("Onboard a supplier".into());
        assert_eq!(apply_edits(&s, &e).unwrap().title, "Onboard a supplier");
        e.document.title = Some("  ".into());
        assert_eq!(apply_edits(&s, &e).unwrap().title, s.title);
    }

    #[test]
    fn out_of_range_index_is_an_error() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.steps.push(entry(StepSource::Recorded(7)));
        let err = apply_edits(&s, &e).unwrap_err();
        assert_eq!(err, EditsError::IndexOutOfRange { index: 7, steps: 5 });
        assert!(err.to_string().contains("step 7"), "{err}");
        e.steps.pop();
        e.steps.push(entry(StepSource::Added {
            screenshot_from: Some(9),
        }));
        assert_eq!(
            e.validate(&s),
            Err(EditsError::IndexOutOfRange { index: 9, steps: 5 })
        );
    }

    #[test]
    fn duplicate_index_is_an_error() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.steps.push(entry(StepSource::Recorded(2)));
        let err = apply_edits(&s, &e).unwrap_err();
        assert_eq!(err, EditsError::DuplicateIndex(2));
        assert!(err.to_string().contains("step 2"), "{err}");
    }

    #[test]
    fn added_step_without_text_is_left_out() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        for (at, text) in [(1, None), (3, Some("  \n"))] {
            e.steps.insert(
                at,
                StepEntry {
                    text: text.map(String::from),
                    ..entry(StepSource::Added {
                        screenshot_from: Some(0),
                    })
                },
            );
        }
        assert_eq!(apply_edits(&s, &e).unwrap(), s);
    }

    #[test]
    fn every_recorded_step_must_be_listed() {
        let s = session5();
        let mut e = Edits::for_session(&s);
        e.steps.remove(3);
        let err = apply_edits(&s, &e).unwrap_err();
        assert_eq!(err, EditsError::MissingStep(3));
        assert_eq!(
            err.to_string(),
            "edits.json does not list step 3 of the recording"
        );
        // A deleted entry still lists its step.
        let mut e = Edits::for_session(&s);
        e.steps[3].deleted = true;
        assert_eq!(e.validate(&s), Ok(()));
    }
}
