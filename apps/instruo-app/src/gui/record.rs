//! Recording from the app: `record` runs on its own thread while the window
//! is a small always-on-top bar with the step count and a Stop button. The
//! bar is left out of screen captures, so it never shows in a screenshot.

use std::{
    ffi::c_void,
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
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    },
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The window's inner size while recording, in points.
const BAR_SIZE: Vec2 = vec2(420.0, 64.0);
/// Gap between the bar and the monitor's edges, in points.
const BAR_MARGIN: f32 = 16.0;
/// The Stop button's size, in points.
const STOP_SIZE: Vec2 = vec2(72.0, 32.0);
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
    pub fn start(
        ctx: &egui::Context,
        frame: &eframe::Frame,
        title: String,
    ) -> Result<Self, String> {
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
        let window = SavedWindow::capture(ctx, frame);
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
                let label = ui.add_sized(
                    [label_width(ui), ui.available_height()],
                    egui::Label::new(self.recorder.label()).wrap(),
                );
                if !self.warnings.is_empty() {
                    label.on_hover_text(self.warnings.join("\n"));
                }
                let stop = ui.add_enabled_ui(!stopping, |ui| {
                    ui.add_sized(STOP_SIZE, egui::Button::new("Stop"))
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
    /// The window itself, if eframe gives its handle.
    hwnd: Option<HWND>,
    inner: Option<Rect>,
    outer: Option<Rect>,
    maximized: bool,
}

impl SavedWindow {
    fn capture(ctx: &egui::Context, frame: &eframe::Frame) -> Self {
        let hwnd = match frame.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => Some(HWND(h.hwnd.get() as *mut c_void)),
            _ => None,
        };
        ctx.input(|i| {
            let v = i.viewport();
            SavedWindow {
                hwnd,
                inner: v.inner_rect,
                outer: v.outer_rect,
                maximized: v.maximized.unwrap_or(false),
            }
        })
    }

    /// Leaves the window out of screen captures (Windows 10 2004 and
    /// later), or puts it back in. Where that fails the recording goes on:
    /// the bar may then show in screenshots.
    fn hide_from_capture(&self, hide: bool) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        let affinity = if hide {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: `hwnd` is this app's own top-level window, which lives as
        // long as the app; a plain value argument.
        let _ = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
    }

    /// The window frame's size (outer minus inner size) in points, from
    /// Windows; also right for a maximized window.
    fn chrome(&self, pixels_per_point: f32) -> Option<Vec2> {
        let hwnd = self.hwnd?;
        let mut window = RECT::default();
        let mut client = RECT::default();
        // SAFETY: this app's own window and local, correctly sized out-structs.
        unsafe {
            GetWindowRect(hwnd, &mut window).ok()?;
            GetClientRect(hwnd, &mut client).ok()?;
        }
        let w = (window.right - window.left) - (client.right - client.left);
        let h = (window.bottom - window.top) - (client.bottom - client.top);
        Some((vec2(w as f32, h as f32) / pixels_per_point).max(Vec2::ZERO))
    }

    fn shrink_to_bar(&self, ctx: &egui::Context) {
        self.hide_from_capture(true);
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
        self.hide_from_capture(false);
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

    /// The bar's outer position: the bottom centre of the work area (the
    /// monitor minus the taskbar) of the monitor the window is on, kept on
    /// screen.
    fn bar_position(&self, ctx: &egui::Context) -> Option<Pos2> {
        let outer = self.outer?;
        let ppp = ctx.pixels_per_point();
        let chrome = self.chrome(ppp).unwrap_or_else(|| match self.inner {
            Some(inner) if !self.maximized => (outer.size() - inner.size()).max(Vec2::ZERO),
            // The usual caption and borders at 100 %, so that the bar
            // stays above the taskbar.
            _ => vec2(16.0, 39.0),
        });
        let bar = BAR_SIZE + chrome;
        let work = work_area(outer.center(), ppp).or_else(|| {
            let size = ctx.input(|i| i.viewport().monitor_size)?;
            Some(Rect::from_min_size(Pos2::ZERO, size))
        })?;
        Some(bar_origin(work, bar))
    }
}

/// The label's width in the bar's row, left of the Stop button.
fn label_width(ui: &egui::Ui) -> f32 {
    ui.available_width() - STOP_SIZE.x - ui.spacing().item_spacing.x
}

/// Where the bar (outer size `bar`) goes in the work area `work`: bottom
/// centre, [`BAR_MARGIN`] above the taskbar, kept on screen.
fn bar_origin(work: Rect, bar: Vec2) -> Pos2 {
    let x = (work.center().x - bar.x / 2.0)
        .min(work.right() - bar.x)
        .max(work.left());
    let y = (work.bottom() - BAR_MARGIN - bar.y).max(work.top());
    pos2(x, y)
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
    use super::*;

    /// Bottom centre, just above the taskbar, clear of the caption buttons
    /// and menus at the top right of the recorded app.
    #[test]
    fn bar_sits_at_the_bottom_centre_of_the_work_area() {
        let work = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1032.0));
        let bar = vec2(420.0, 100.0);
        assert_eq!(bar_origin(work, bar), pos2(750.0, 1032.0 - 16.0 - 100.0));
        // A second monitor to the left, with the taskbar at its top.
        let work = Rect::from_min_max(pos2(-1280.0, 40.0), pos2(0.0, 1024.0));
        assert_eq!(bar_origin(work, bar), pos2(-850.0, 1024.0 - 16.0 - 100.0));
        // Too small for the bar: kept at the top-left corner, on screen.
        let work = Rect::from_min_max(pos2(0.0, 0.0), pos2(300.0, 90.0));
        assert_eq!(bar_origin(work, bar), pos2(0.0, 0.0));
    }

    /// The longest label the bar shows, with the app's fonts at the
    /// default size: at most two lines, all of it inside the bar.
    #[test]
    fn longest_bar_label_fits_in_two_lines() {
        let ctx = egui::Context::default();
        ctx.set_fonts(super::super::fonts::load().expect("Windows has Segoe UI or Arial"));
        let label = format!(
            "Recording… 9999 steps · Stop with the Stop button; {} is used by another app.",
            instruo_app::recording::STOP_HOTKEY
        );
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, BAR_SIZE)),
            ..Default::default()
        };
        let mut measured = None;
        // New fonts take effect from the second pass.
        for _ in 0..2 {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        let width = label_width(ui);
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let galley = ui.ctx().fonts_mut(|f| {
                            f.layout(label.clone(), font, egui::Color32::WHITE, width)
                        });
                        measured = Some((
                            galley.rows.len(),
                            galley.size(),
                            width,
                            ui.available_height(),
                        ));
                    });
                });
            });
            // No renderer takes the font texture here.
            output.textures_delta.clear();
        }
        let (rows, size, width, height) = measured.unwrap();
        assert!(rows <= 2, "{rows} lines");
        assert!(
            size.x <= width && size.y <= height,
            "{size:?} in {width} × {height}"
        );
    }

    #[test]
    fn hotkey_label_matches_the_recorder() {
        assert_eq!(
            instruo_app::recording::STOP_HOTKEY,
            instruo_capture::STOP_HOTKEY_LABEL
        );
    }
}
