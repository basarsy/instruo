//! Recording from the app: `record` runs on its own thread while the window
//! is a small always-on-top bar with the step count and a Stop button.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{self, Pos2, Rect, Vec2, ViewportCommand, WindowLevel, pos2, vec2};
use instruo_app::{
    recent::sessions_root,
    recording::{NOTHING_RECORDED, RecState, Recorder, new_session_dir, remove_if_empty},
};
use instruo_capture::{RecordOptions, RecorderEvent, StopFlag};
use windows::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
};

/// The window's inner size while recording, in points.
const BAR_SIZE: Vec2 = vec2(420.0, 64.0);
/// Gap between the bar and the monitor's edges, in points.
const BAR_MARGIN: f32 = 16.0;
/// How long closing the window waits for `record` to save.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// What the recording thread tells the window.
enum Msg {
    Started(bool),
    Step,
    Warning(String),
    /// `record` returned: the session folder and its step count, or why it
    /// failed. Always the last message.
    Finished(Result<(PathBuf, usize), String>),
}

/// Where the recording leaves the app.
pub enum Outcome {
    /// Open the editor on this recording.
    Open(PathBuf),
    /// Back to the home screen with a notice, or an error shown in red.
    Home { message: String, error: bool },
}

pub struct Recording {
    recorder: Recorder,
    stop: StopFlag,
    rx: mpsc::Receiver<Msg>,
    /// Steps in the saved session, once `record` has returned.
    saved_steps: Option<usize>,
    /// Recorder warnings, shown in the bar's tooltip.
    warnings: Vec<String>,
    window: SavedWindow,
}

impl Recording {
    /// Starts recording `title` and turns the window into the bar. On
    /// failure, the label to show on the home screen (the window is left
    /// alone).
    pub fn start(ctx: &egui::Context, title: String) -> Result<Self, String> {
        let mut recorder = Recorder::new();
        recorder.start();
        let fail = |mut recorder: Recorder, reason: String| {
            recorder.on_finished(Err(reason));
            recorder.label()
        };
        let Some(root) = sessions_root() else {
            return Err(fail(recorder, "LOCALAPPDATA is not set".into()));
        };
        // `record` creates the folder and refuses one that is not empty.
        let dir = new_session_dir(&root, &instruo_core::local_stamp_now());
        let stop = StopFlag::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let opts = RecordOptions {
            session_dir: dir.clone(),
            title,
            duration: None,
            max_clicks: None,
            ignore_process: Some(std::process::id()),
        };
        let thread_stop = Arc::clone(&stop);
        let repaint = ctx.clone();
        let spawned = thread::Builder::new()
            .name("recorder".into())
            .spawn(move || {
                // Repaint after every message: the bar is rarely focused, so
                // no input event would wake the window otherwise.
                let send = |msg| {
                    let _ = tx.send(msg);
                    repaint.request_repaint();
                };
                let result = instruo_capture::record(opts, thread_stop, |event| match event {
                    RecorderEvent::Started { stop_hotkey } => send(Msg::Started(stop_hotkey)),
                    RecorderEvent::Step(_) => send(Msg::Step),
                    RecorderEvent::Warning(w) => send(Msg::Warning(w)),
                    RecorderEvent::Trace(_) => {}
                });
                send(Msg::Finished(
                    result
                        .map(|session| (dir, session.steps.len()))
                        .map_err(|e| format!("{e:#}")),
                ));
            });
        if let Err(e) = spawned {
            return Err(fail(recorder, e.to_string()));
        }
        let window = SavedWindow::capture(ctx);
        window.shrink_to_bar(ctx);
        Ok(Recording {
            recorder,
            stop,
            rx,
            saved_steps: None,
            warnings: Vec::new(),
            window,
        })
    }

    /// Draws the bar; returns where to go once `record` has returned.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Outcome> {
        self.poll();
        let outcome = match self.recorder.state().clone() {
            RecState::Done(dir) => Some(match self.saved_steps {
                Some(0) => {
                    // Only an untouched folder is deleted; a failure to
                    // delete just leaves an empty recording in the list.
                    let _ = remove_if_empty(&dir);
                    Outcome::Home {
                        message: NOTHING_RECORDED.to_string(),
                        error: false,
                    }
                }
                _ => Outcome::Open(dir),
            }),
            RecState::Failed(_) => Some(Outcome::Home {
                message: self.recorder.label(),
                error: true,
            }),
            _ => None,
        };
        if outcome.is_some() {
            self.window.restore(ui.ctx());
            return outcome;
        }

        let stopping = *self.recorder.state() == RecState::Stopping;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let stop_size = vec2(72.0, 32.0);
                let label_width = ui.available_width() - stop_size.x - ui.spacing().item_spacing.x;
                let label = ui.add_sized(
                    [label_width, ui.available_height()],
                    egui::Label::new(self.recorder.label()).wrap(),
                );
                if !self.warnings.is_empty() {
                    label.on_hover_text(self.warnings.join("\n"));
                }
                let stop = ui.add_enabled_ui(!stopping, |ui| {
                    ui.add_sized(stop_size, egui::Button::new("Stop"))
                });
                if stop.inner.clicked() {
                    self.request_stop();
                }
            });
        });
        // A backstop for the thread's repaints.
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        None
    }

    /// The window is closing: stops the recording and waits up to
    /// [`CLOSE_WAIT`] for it to be saved. The recording is kept.
    pub fn on_exit(&mut self) {
        self.request_stop();
        let deadline = Instant::now() + CLOSE_WAIT;
        while self.recorder.running() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(msg) => self.handle(msg),
                Err(_) => break,
            }
        }
    }

    fn request_stop(&mut self) {
        if self.recorder.request_stop() {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(msg) => self.handle(msg),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The thread ended without saying so (a panic).
                    let reason = self.with_last_warning("the recorder stopped unexpectedly".into());
                    self.recorder.on_finished(Err(reason));
                    break;
                }
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Started(hotkey) => self.recorder.on_started(hotkey),
            Msg::Step => self.recorder.on_step(),
            Msg::Warning(w) => self.warnings.push(w),
            Msg::Finished(result) => {
                let result = match result {
                    Ok((dir, steps)) => {
                        self.saved_steps = Some(steps);
                        Ok(dir)
                    }
                    Err(reason) => Err(self.with_last_warning(reason)),
                };
                self.recorder.on_finished(result);
            }
        }
    }

    /// `reason` followed by the recorder's last warning, which often says
    /// what went wrong first.
    fn with_last_warning(&self, reason: String) -> String {
        match self.warnings.last() {
            Some(w) => format!("{reason} ({w})"),
            None => reason,
        }
    }
}

/// The window's size and place before it became the bar.
struct SavedWindow {
    inner: Option<Rect>,
    outer: Option<Rect>,
    maximized: bool,
}

impl SavedWindow {
    fn capture(ctx: &egui::Context) -> Self {
        ctx.input(|i| {
            let v = i.viewport();
            SavedWindow {
                inner: v.inner_rect,
                outer: v.outer_rect,
                maximized: v.maximized.unwrap_or(false),
            }
        })
    }

    fn shrink_to_bar(&self, ctx: &egui::Context) {
        if self.maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        // The normal minimum size would stop the window from shrinking.
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(BAR_SIZE));
        ctx.send_viewport_cmd(ViewportCommand::Resizable(false));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(BAR_SIZE));
        if let Some(pos) = self.bar_position(ctx) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
        }
    }

    fn restore(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(super::MIN_SIZE));
        ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
        if self.maximized {
            // The size before maximizing is unknown; un-maximizing later
            // gives the default size instead of the bar's.
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(super::DEFAULT_SIZE));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        } else {
            if let Some(inner) = self.inner {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(inner.size()));
            }
            if let Some(outer) = self.outer {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(outer.min));
            }
        }
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    /// The bar's outer position: the top-right of the work area (the monitor
    /// minus the taskbar) of the monitor the window is on, kept on screen.
    fn bar_position(&self, ctx: &egui::Context) -> Option<Pos2> {
        let outer = self.outer?;
        let chrome = match self.inner {
            Some(inner) if !self.maximized => (outer.size() - inner.size()).max(Vec2::ZERO),
            _ => Vec2::ZERO,
        };
        let bar = BAR_SIZE + chrome;
        let work = work_area(outer.center(), ctx.pixels_per_point()).or_else(|| {
            let size = ctx.input(|i| i.viewport().monitor_size)?;
            Some(Rect::from_min_size(Pos2::ZERO, size))
        })?;
        let x = (work.right() - BAR_MARGIN - bar.x).max(work.left());
        let y = (work.top() + BAR_MARGIN).min((work.bottom() - bar.y).max(work.top()));
        Some(pos2(x, y))
    }
}

/// The work area, in points, of the monitor nearest `center` (in points).
/// Window positions are physical pixels divided by `pixels_per_point`.
fn work_area(center: Pos2, pixels_per_point: f32) -> Option<Rect> {
    let pt = POINT {
        x: (center.x * pixels_per_point).round() as i32,
        y: (center.y * pixels_per_point).round() as i32,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain value arguments and a local, correctly sized out-struct.
    let ok = unsafe {
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info)
    };
    if !ok.as_bool() {
        return None;
    }
    let r = info.rcWork;
    let px = |v: i32| v as f32 / pixels_per_point;
    Some(Rect::from_min_max(
        pos2(px(r.left), px(r.top)),
        pos2(px(r.right), px(r.bottom)),
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn hotkey_label_matches_the_recorder() {
        assert_eq!(
            instruo_app::recording::STOP_HOTKEY,
            instruo_capture::STOP_HOTKEY_LABEL
        );
    }
}
