//! Checks a recording's screenshots for sensitive text on a background
//! thread with the Windows OCR engine, filling the shared OCR cache that the
//! previews read.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError, channel},
    },
    thread,
};

use eframe::egui::{self, Ui};
use instruo_app::ocr_job::{run_ocr_job, screenshot_files};
use instruo_capture::Ocr;
use instruo_core::{Session, ocr_cache::OcrCache};

enum Message {
    /// The cache on disk is loaded into the shared one; `n` screenshots
    /// need checking.
    Started(usize),
    /// `k` of `n` are checked; the shared cache already holds them.
    Progress(usize, usize),
    /// The job ended; `Err` holds why the screenshots can't be checked.
    Finished(Result<(), String>),
}

/// Where the check of the screenshots stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanState {
    Running,
    Finished,
    /// OCR is unavailable or failed; some screenshots stay unchecked.
    Failed,
}

enum State {
    Running { done: usize, total: Option<usize> },
    Finished,
    Failed(String),
}

/// The background check of one recording. Dropping it stops the job before
/// its next screenshot.
pub struct OcrStatus {
    pub cache: Arc<Mutex<OcrCache>>,
    /// Bumped whenever `cache` gains entries, so previews re-render.
    pub generation: u64,
    state: State,
    messages: Receiver<Message>,
    stop: Arc<AtomicBool>,
}

impl Drop for OcrStatus {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn lock(cache: &Mutex<OcrCache>) -> MutexGuard<'_, OcrCache> {
    cache.lock().unwrap_or_else(|e| e.into_inner())
}

impl OcrStatus {
    /// Starts checking the screenshots of `raw` that `ocr.json` has no valid
    /// entry for. It counts as running from here on, so no preview shows an
    /// unchecked screenshot as if it were checked.
    pub fn start(ctx: egui::Context, session_dir: PathBuf, raw: &Session) -> Self {
        let files = screenshot_files(raw);
        let cache = Arc::new(Mutex::new(OcrCache::default()));
        let shared = cache.clone();
        let (tx, messages) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let send = |m| {
                let _ = tx.send(m);
                ctx.request_repaint();
            };
            let mut local = OcrCache::load(&session_dir);
            *lock(&shared) = local.clone();
            send(Message::Started(local.missing(&session_dir, &files).len()));
            let names: HashMap<PathBuf, &String> =
                files.iter().map(|f| (session_dir.join(f), f)).collect();
            // The engine is created only when something needs checking.
            let mut engine: Option<Ocr> = None;
            let result = run_ocr_job(
                &session_dir,
                &files,
                &mut local,
                |path| {
                    anyhow::ensure!(!stopped.load(Ordering::Relaxed), "stopped");
                    let ocr = match &mut engine {
                        Some(ocr) => ocr,
                        slot => slot.insert(Ocr::new()?),
                    };
                    let lines = ocr.read_file(path)?;
                    if let Some(file) = names.get(path) {
                        // In the shared cache before the progress message
                        // bumps the previews' generation.
                        lock(&shared).insert(&session_dir, file, lines.clone())?;
                    }
                    Ok(lines)
                },
                |k, n| send(Message::Progress(k, n)),
            );
            if !stopped.load(Ordering::Relaxed) {
                send(Message::Finished(result.map_err(|e| format!("{e:#}"))));
            }
        });
        OcrStatus {
            cache,
            generation: 0,
            state: State::Running {
                done: 0,
                total: None,
            },
            messages,
            stop,
        }
    }

    /// Takes the job's messages.
    pub fn poll(&mut self) {
        loop {
            let message = match self.messages.try_recv() {
                Ok(m) => m,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    if matches!(self.state, State::Running { .. }) {
                        self.state = State::Failed("the check stopped unexpectedly".into());
                    }
                    return;
                }
            };
            match message {
                Message::Started(n) => {
                    self.generation += 1;
                    self.state = State::Running {
                        done: 0,
                        total: Some(n),
                    };
                }
                Message::Progress(k, n) => {
                    self.generation += 1;
                    self.state = State::Running {
                        done: k,
                        total: Some(n),
                    };
                }
                Message::Finished(Ok(())) => self.state = State::Finished,
                Message::Finished(Err(reason)) => self.state = State::Failed(reason),
            }
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    /// A copy of the OCR results so far.
    pub fn snapshot(&self) -> OcrCache {
        lock(&self.cache).clone()
    }

    pub fn scan_state(&self) -> ScanState {
        match self.state {
            State::Running { .. } => ScanState::Running,
            State::Finished => ScanState::Finished,
            State::Failed(_) => ScanState::Failed,
        }
    }

    /// The progress or failure banner, if any.
    pub fn banner(&self, ui: &mut Ui) {
        match &self.state {
            State::Running {
                done,
                total: Some(total),
            } if *total > 0 => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "Checking screenshots for sensitive text… ({} of {total})",
                        (done + 1).min(*total)
                    ));
                });
            }
            State::Failed(reason) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "Screenshots can't be checked for sensitive text on this computer: \
                         {reason}. Review them yourself before sharing."
                    ),
                );
            }
            _ => {}
        }
    }
}
