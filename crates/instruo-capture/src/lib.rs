//! Windows recorder: watches mouse clicks and turns each one into a [`Step`]
//! with a screenshot, the UI Automation element under the cursor and the
//! top-level window it belongs to.
//!
//! Design constraints (see README for the reasoning):
//! - **No keyboard hook.** Typed text is recovered by re-reading the value of
//!   the last clicked editable field through UI Automation. Password fields
//!   are never read.
//! - The low-level mouse hook callback only timestamps the event and pushes
//!   it onto a channel; all slow work (UIA, screenshots, disk) happens on the
//!   worker thread so the system input queue is never stalled.
//! - Nothing leaves the machine: output is a local session directory.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

pub use instruo_core::{Session, Step};

/// Default hotkey that stops a recording: Ctrl+Shift+F9.
pub const STOP_HOTKEY_LABEL: &str = "Ctrl+Shift+F9";

#[derive(Debug, Clone)]
pub struct RecordOptions {
    /// Directory the session is written to. Created if missing; must not
    /// already contain a session.
    pub session_dir: PathBuf,
    pub title: String,
    /// Stop automatically after this long.
    pub duration: Option<Duration>,
    /// Stop automatically after this many recorded clicks.
    pub max_clicks: Option<usize>,
    /// Clicks on windows of this process id are dropped before any work is
    /// done for them: no step, screenshot or field sampling, and they do not
    /// count toward `max_clicks`. The editor passes its own pid so its
    /// recording bar never becomes a step.
    pub ignore_process: Option<u32>,
}

/// Set to `true` from any thread (e.g. a Ctrl+C handler) to end recording.
pub type StopFlag = Arc<AtomicBool>;

/// Progress notifications from [`record`].
#[derive(Debug)]
pub enum RecorderEvent<'a> {
    /// Hooks are installed. `stop_hotkey` is false if another app already
    /// owns the stop hotkey.
    Started {
        stop_hotkey: bool,
    },
    Step(&'a Step),
    Warning(String),
    /// Per-click timing, only when `INSTRUO_TRACE_TIMING` is set.
    Trace(String),
}

mod filter;
mod lookup;

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{enable_dpi_awareness, ocr::Ocr, record};

/// On-device OCR is only available on Windows; [`Ocr::new`] fails elsewhere.
#[cfg(not(windows))]
pub struct Ocr;

#[cfg(not(windows))]
impl Ocr {
    pub fn new() -> anyhow::Result<Self> {
        anyhow::bail!("on-device OCR is only available on Windows")
    }

    pub fn read_file(
        &self,
        _path: &std::path::Path,
    ) -> anyhow::Result<Vec<Vec<instruo_core::redact::OcrWord>>> {
        anyhow::bail!("on-device OCR is only available on Windows")
    }
}

#[cfg(not(windows))]
pub fn enable_dpi_awareness() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn record(
    _opts: RecordOptions,
    _stop: StopFlag,
    _on_event: impl FnMut(RecorderEvent<'_>),
) -> anyhow::Result<Session> {
    anyhow::bail!("recording is only supported on Windows")
}
