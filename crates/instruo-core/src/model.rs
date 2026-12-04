//! Session data model. Everything here is plain data that is serialized to
//! `session.json` inside a session directory.
//!
//! All coordinates are **physical screen pixels** in virtual-desktop space
//! (the recorder runs per-monitor DPI aware). Screenshots carry their own
//! origin so exporters can map screen coordinates into image pixels.

use std::{fs, io, path::Path};

pub use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// Local-time stamp with millisecond precision for naming session
/// directories, e.g. `20261202-142530-123`.
pub fn local_stamp_now() -> String {
    let now = jiff::ZonedDateTime::now();
    format!("{}-{:03}", now.strftime("%Y%m%d-%H%M%S"), now.millisecond())
}

/// Current on-disk format version of `session.json`.
pub const SESSION_FORMAT_VERSION: u32 = 1;

/// File name of the session manifest inside a session directory.
pub const SESSION_FILE: &str = "session.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }

    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let r = Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (!r.is_empty()).then_some(r)
    }

    /// Returns this rect translated so that `origin` becomes (0, 0).
    pub fn relative_to(&self, origin: Point) -> Rect {
        Rect {
            left: self.left - origin.x,
            top: self.top - origin.y,
            right: self.right - origin.x,
            bottom: self.bottom - origin.y,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Click {
        button: MouseButton,
    },
    DoubleClick {
        button: MouseButton,
    },
    /// Text entered into an editable field. Detected by comparing the field's
    /// value when it was clicked with its value when the user moved on.
    /// Never produced for password fields.
    EnterText {
        text: String,
    },
    /// A step added in the editor: no click, just its `Step::text`.
    Note,
}

/// Normalized UI Automation control kinds we write templates for.
/// Anything else is kept as `Other` with the raw UIA localized name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Button,
    SplitButton,
    CheckBox,
    RadioButton,
    ComboBox,
    Edit,
    Document,
    Hyperlink,
    MenuItem,
    TabItem,
    ListItem,
    TreeItem,
    DataItem,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ElementInfo {
    pub name: String,
    pub control: Option<ControlKind>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub automation_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub class_name: String,
    pub bounds: Option<Rect>,
    #[serde(default)]
    pub is_password: bool,
    /// For a clicked checkbox: whether it was ticked when the user moved on
    /// (read at the next click, or when recording stopped). `None` when
    /// unknown, including recordings made before this was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WindowInfo {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub process: String,
    /// Visible frame of the top-level window.
    pub bounds: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screenshot {
    /// Path relative to the session directory.
    pub file: String,
    /// Screen coordinates of the image's top-left pixel.
    pub origin: Point,
    pub width: u32,
    pub height: u32,
}

impl Screenshot {
    pub fn screen_rect(&self) -> Rect {
        Rect {
            left: self.origin.x,
            top: self.origin.y,
            right: self.origin.x + self.width as i32,
            bottom: self.origin.y + self.height as i32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Milliseconds since the session started.
    pub at_ms: u64,
    pub action: Action,
    /// Cursor position for click actions.
    pub point: Option<Point>,
    pub element: Option<ElementInfo>,
    pub window: WindowInfo,
    pub screenshot: Option<Screenshot>,
    /// Replaces the generated sentence (Markdown: `**bold**`, backslash escapes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Boxes drawn by the user to hide, in screen coordinates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_redactions: Vec<Rect>,
}

impl Step {
    /// Area to highlight in the screenshot: the element if known, otherwise
    /// a small box around the click point.
    pub fn highlight(&self) -> Option<Rect> {
        const HALF: i32 = 14;
        self.element
            .as_ref()
            .and_then(|e| e.bounds)
            .filter(|b| !b.is_empty())
            .or_else(|| {
                self.point.map(|p| Rect {
                    left: p.x - HALF,
                    top: p.y - HALF,
                    right: p.x + HALF,
                    bottom: p.y + HALF,
                })
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub format_version: u32,
    pub title: String,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub steps: Vec<Step>,
}

impl Session {
    pub fn new(title: impl Into<String>, started_at: Timestamp) -> Self {
        Self {
            format_version: SESSION_FORMAT_VERSION,
            title: title.into(),
            started_at,
            ended_at: None,
            steps: Vec::new(),
        }
    }

    /// Recording date in the machine's local time zone, as `YYYY-MM-DD`.
    pub fn recorded_date(&self) -> String {
        self.started_at
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d")
            .to_string()
    }

    pub fn save(&self, session_dir: &Path) -> io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        // Write-then-rename so a crash never leaves a truncated manifest.
        let tmp = session_dir.join(format!("{SESSION_FILE}.tmp"));
        fs::write(&tmp, json)?;
        fs::rename(tmp, session_dir.join(SESSION_FILE))
    }

    pub fn load(session_dir: &Path) -> io::Result<Self> {
        let json = fs::read_to_string(session_dir.join(SESSION_FILE))?;
        let session: Self = serde_json::from_str(&json).map_err(io::Error::other)?;
        if session.format_version > SESSION_FORMAT_VERSION {
            return Err(io::Error::other(format!(
                "session format v{} is newer than supported v{SESSION_FORMAT_VERSION}",
                session.format_version
            )));
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample_session() -> Session {
        let mut s = Session::new("Create change request", Timestamp::UNIX_EPOCH);
        s.steps.push(Step {
            at_ms: 1200,
            action: Action::Click {
                button: MouseButton::Left,
            },
            point: Some(Point { x: 100, y: 200 }),
            element: Some(ElementInfo {
                name: "Save".into(),
                control: Some(ControlKind::Button),
                bounds: Some(Rect {
                    left: 90,
                    top: 190,
                    right: 150,
                    bottom: 215,
                }),
                ..Default::default()
            }),
            window: WindowInfo {
                title: "Change Request".into(),
                process: "app.exe".into(),
                bounds: None,
            },
            screenshot: Some(Screenshot {
                file: "shots/0001.png".into(),
                origin: Point { x: 0, y: 0 },
                width: 1920,
                height: 1080,
            }),
            text: None,
            manual_redactions: Vec::new(),
        });
        s
    }

    #[test]
    fn session_round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("instruo-core-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let s = sample_session();
        s.save(&dir).unwrap();
        assert_eq!(Session::load(&dir).unwrap(), s);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_sessions_written_with_chrono() {
        // M1 sessions serialized timestamps with chrono; they must still load.
        let json = r#"{"format_version":1,"title":"t","started_at":"2026-12-02T02:44:25.123456789Z","ended_at":null,"steps":[]}"#;
        let s: Session = serde_json::from_str(json).unwrap();
        assert_eq!(s.started_at.as_millisecond(), 1_796_179_465_123);
    }

    #[test]
    fn local_stamp_shape() {
        let s = local_stamp_now();
        assert_eq!(s.len(), "20261202-142530-123".len(), "{s}");
    }

    #[test]
    fn rejects_newer_format() {
        let dir = std::env::temp_dir().join(format!("instruo-core-newer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut s = sample_session();
        s.format_version = SESSION_FORMAT_VERSION + 1;
        s.save(&dir).unwrap();
        assert!(Session::load(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn highlight_falls_back_to_point() {
        let mut step = sample_session().steps.remove(0);
        assert_eq!(step.highlight().unwrap().left, 90);
        step.element = None;
        let h = step.highlight().unwrap();
        assert!(h.contains(Point { x: 100, y: 200 }));
    }

    #[test]
    fn rect_intersection() {
        let a = Rect {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        let b = Rect {
            left: 5,
            top: 5,
            right: 20,
            bottom: 20,
        };
        assert_eq!(
            a.intersect(&b),
            Some(Rect {
                left: 5,
                top: 5,
                right: 10,
                bottom: 10
            })
        );
        let c = Rect {
            left: 10,
            top: 10,
            right: 20,
            bottom: 20,
        };
        assert_eq!(a.intersect(&c), None);
    }

    #[test]
    fn old_session_json_still_loads() {
        let json = serde_json::to_string(&sample_session()).unwrap();
        assert!(!json.contains("\"text\"") && !json.contains("manual_redactions"));
        let s: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(s.steps[0].text, None);
        assert!(s.steps[0].manual_redactions.is_empty());
    }
}
