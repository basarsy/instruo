//! Recording from the app: the state the recording bar shows, with no
//! threads and no GUI. The GUI runs `record` on a thread and feeds its
//! events in here.

use std::path::{Path, PathBuf};

use instruo_core::SESSION_FILE;

/// The recorder's stop hotkey, as `instruo_capture::STOP_HOTKEY_LABEL`
/// spells it (that crate is Windows-only; the GUI checks they agree).
pub const STOP_HOTKEY: &str = "Ctrl+Shift+F9";

/// Title used when the title field is left empty.
pub const UNTITLED: &str = "Untitled procedure";

/// Shown on the home screen after a recording without steps.
pub const NOTHING_RECORDED: &str = "Nothing was recorded.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecState {
    Idle,
    Starting,
    Recording { steps: usize, hotkey: bool },
    Stopping,
    Done(PathBuf),
    Failed(String),
}

#[derive(Debug)]
pub struct Recorder {
    state: RecState,
    /// The recorder's hooks came in for the current recording: a failure
    /// after that ended a recording that ran.
    started: bool,
}

impl Default for Recorder {
    fn default() -> Self {
        Recorder {
            state: RecState::Idle,
            started: false,
        }
    }
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Idle → Starting. False if a recording is already under way.
    pub fn start(&mut self) -> bool {
        if self.running() {
            return false;
        }
        self.state = RecState::Starting;
        self.started = false;
        true
    }

    /// The recorder's hooks are in; `hotkey` is false if another app owns
    /// the stop hotkey. Ignored after a stop request.
    pub fn on_started(&mut self, hotkey: bool) {
        if self.running() {
            self.started = true;
        }
        if self.state == RecState::Starting {
            self.state = RecState::Recording { steps: 0, hotkey };
        }
    }

    /// One more step was recorded.
    pub fn on_step(&mut self) {
        if let RecState::Recording { steps, .. } = &mut self.state {
            *steps += 1;
        }
    }

    /// Asks the recording to stop. True the first time, when the caller must
    /// set the stop flag; false if it is not running or already stopping.
    pub fn request_stop(&mut self) -> bool {
        match self.state {
            RecState::Starting | RecState::Recording { .. } => {
                self.state = RecState::Stopping;
                true
            }
            _ => false,
        }
    }

    /// `record` returned: the session folder, or why it failed. Accepted
    /// whether or not a stop was requested (the hotkey ends `record` by
    /// itself).
    pub fn on_finished(&mut self, result: Result<PathBuf, String>) {
        if self.running() {
            self.state = match result {
                Ok(dir) => RecState::Done(dir),
                Err(reason) => RecState::Failed(reason),
            };
        }
    }

    /// The text the bar (or, after a failure, the home screen) shows.
    pub fn label(&self) -> String {
        match &self.state {
            RecState::Idle | RecState::Done(_) => String::new(),
            RecState::Starting => "Starting…".to_string(),
            RecState::Recording { steps, hotkey } => {
                let count = if *steps == 1 {
                    "1 step".to_string()
                } else {
                    format!("{steps} steps")
                };
                if *hotkey {
                    format!("Recording… {count} · Stop: {STOP_HOTKEY}")
                } else {
                    format!(
                        "Recording… {count} · Stop with the button below; \
                         {STOP_HOTKEY} is used by another app."
                    )
                }
            }
            RecState::Stopping => "Saving…".to_string(),
            RecState::Failed(reason) if self.started => format!(
                "Recording stopped with an error: {reason}. What was recorded so far is saved."
            ),
            RecState::Failed(reason) => format!("Recording could not start: {reason}"),
        }
    }

    /// `record` has been started and has not returned yet.
    pub fn running(&self) -> bool {
        matches!(
            self.state,
            RecState::Starting | RecState::Recording { .. } | RecState::Stopping
        )
    }

    pub fn state(&self) -> &RecState {
        &self.state
    }
}

/// The folder a new recording is saved to.
pub fn new_session_dir(root: &Path, stamp: &str) -> PathBuf {
    root.join(stamp)
}

/// The title to record under: `typed`, trimmed, or [`UNTITLED`].
pub fn title_or_untitled(typed: &str) -> String {
    match typed.trim() {
        "" => UNTITLED.to_string(),
        t => t.to_string(),
    }
}

/// Deletes `dir` if it is an empty recording: nothing in it but
/// `session.json` and an empty `shots/` folder. Returns whether it was
/// deleted; anything else in the folder keeps it.
pub fn remove_if_empty(dir: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let kind = entry.file_type()?;
        let expected = if name == SESSION_FILE {
            kind.is_file()
        } else if name == "shots" {
            kind.is_dir() && std::fs::read_dir(entry.path())?.next().is_none()
        } else {
            false
        };
        if !expected {
            return Ok(false);
        }
    }
    std::fs::remove_dir_all(dir)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn recording(steps: usize, hotkey: bool) -> Recorder {
        let mut r = Recorder::new();
        assert!(r.start());
        r.on_started(hotkey);
        for _ in 0..steps {
            r.on_step();
        }
        r
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "instruo-app-recording-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn labels_follow_state() {
        let mut r = Recorder::new();
        assert!(r.start());
        assert_eq!(r.label(), "Starting…");
        r.on_started(true);
        assert_eq!(r.label(), "Recording… 0 steps · Stop: Ctrl+Shift+F9");
        r.on_step();
        assert_eq!(r.label(), "Recording… 1 step · Stop: Ctrl+Shift+F9");
        r.on_step();
        assert_eq!(r.label(), "Recording… 2 steps · Stop: Ctrl+Shift+F9");
        assert!(r.request_stop());
        assert_eq!(r.label(), "Saving…");
        r.on_finished(Err("disk full".into()));
        assert_eq!(
            r.label(),
            "Recording stopped with an error: disk full. What was recorded so far is saved."
        );
    }

    #[test]
    fn hotkey_taken_label() {
        let r = recording(3, false);
        assert_eq!(
            r.label(),
            "Recording… 3 steps · Stop with the button below; Ctrl+Shift+F9 is used by another app."
        );
        assert_eq!(
            recording(1, false).label(),
            "Recording… 1 step · Stop with the button below; Ctrl+Shift+F9 is used by another app."
        );
    }

    #[test]
    fn start_failure_returns_home_with_message() {
        let mut r = Recorder::new();
        assert!(r.start());
        r.on_finished(Err("x".into()));
        assert_eq!(r.state(), &RecState::Failed("x".into()));
        assert_eq!(r.label(), "Recording could not start: x");
    }

    #[test]
    fn failure_after_start_says_it_stopped() {
        let mut r = recording(2, true);
        r.on_finished(Err("disk full".into()));
        assert_eq!(r.state(), &RecState::Failed("disk full".into()));
        assert_eq!(
            r.label(),
            "Recording stopped with an error: disk full. What was recorded so far is saved."
        );
        // Also after a stop request (the final save failed).
        let mut r = recording(1, true);
        assert!(r.request_stop());
        r.on_finished(Err("x".into()));
        assert_eq!(
            r.label(),
            "Recording stopped with an error: x. What was recorded so far is saved."
        );
        // The next recording that fails before it starts says so again.
        let mut r = recording(0, true);
        r.on_finished(Ok(PathBuf::from("d")));
        assert!(r.start());
        r.on_finished(Err("y".into()));
        assert_eq!(r.label(), "Recording could not start: y");
    }

    #[test]
    fn stop_is_idempotent() {
        let mut r = recording(0, true);
        assert!(r.request_stop());
        assert!(!r.request_stop());
        assert_eq!(r.state(), &RecState::Stopping);
    }

    #[test]
    fn stop_before_started_is_honoured() {
        let mut r = Recorder::new();
        assert!(r.start());
        assert!(r.request_stop());
        assert!(!r.request_stop());
        // A late Started must not undo the stop.
        r.on_started(true);
        assert_eq!(r.state(), &RecState::Stopping);
        assert!(!Recorder::new().request_stop());
    }

    #[test]
    fn closing_while_recording_stops_and_keeps_the_session() {
        let mut r = recording(2, true);
        assert!(r.request_stop());
        let dir = PathBuf::from("sessions/20261203-101500-000");
        r.on_finished(Ok(dir.clone()));
        assert_eq!(r.state(), &RecState::Done(dir));
    }

    #[test]
    fn recorder_ending_by_itself_is_done() {
        // The hotkey, `duration` or `max_clicks` end `record` without a stop
        // request: still Recording when it returns.
        let mut r = recording(4, true);
        let dir = PathBuf::from("d");
        r.on_finished(Ok(dir.clone()));
        assert_eq!(r.state(), &RecState::Done(dir));
        assert!(!r.request_stop());
    }

    #[test]
    fn start_only_from_idle() {
        let mut r = recording(0, true);
        assert!(!r.start());
        assert!(matches!(r.state(), RecState::Recording { .. }));
    }

    #[test]
    fn new_session_dir_uses_stamp() {
        let root = Path::new("root");
        assert_eq!(
            new_session_dir(root, "20261203-101500-123"),
            root.join("20261203-101500-123")
        );
    }

    #[test]
    fn empty_title_is_untitled() {
        assert_eq!(title_or_untitled(""), "Untitled procedure");
        assert_eq!(title_or_untitled("  \t "), "Untitled procedure");
        assert_eq!(
            title_or_untitled("  Register a supplier "),
            "Register a supplier"
        );
    }

    #[test]
    fn removes_only_empty_recordings() {
        let root = temp("remove");
        let empty = root.join("empty");
        fs::create_dir_all(empty.join("shots")).unwrap();
        fs::write(empty.join("session.json"), "{}").unwrap();
        assert!(remove_if_empty(&empty).unwrap());
        assert!(!empty.exists());

        let shot = root.join("shot");
        fs::create_dir_all(shot.join("shots")).unwrap();
        fs::write(shot.join("session.json"), "{}").unwrap();
        fs::write(shot.join("shots").join("0001.png"), "x").unwrap();
        assert!(!remove_if_empty(&shot).unwrap());
        assert!(shot.join("shots").join("0001.png").exists());

        let other = root.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("session.json"), "{}").unwrap();
        fs::write(other.join("notes.txt"), "keep").unwrap();
        assert!(!remove_if_empty(&other).unwrap());
        assert!(other.join("notes.txt").exists());

        fs::remove_dir_all(&root).unwrap();
    }
}
