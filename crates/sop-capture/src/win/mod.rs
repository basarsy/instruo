mod field;
mod hook;
mod screen;
mod uia;

use std::{
    fs,
    path::PathBuf,
    sync::{atomic::Ordering, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use image::RgbaImage;
use sop_core::{
    Action, ControlKind, ElementInfo, Point, Screenshot, Session, Step, WindowInfo,
    normalize::{NormalizeOptions, normalize},
};
use windows::Win32::{
    Foundation::{HWND, POINT},
    System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    UI::{
        Accessibility::IUIAutomationElement,
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::GetDoubleClickTime,
        WindowsAndMessaging::GetCursorPos,
    },
};

use crate::{RecordOptions, RecorderEvent, StopFlag};
use field::FieldValue;
use hook::{HookEvent, InputHook};

/// How often the value of the active editable field is sampled while idle.
const FIELD_POLL: Duration = Duration::from_millis(50);
/// Stored typed text is capped; comparisons use the full value.
const MAX_STORED_TEXT: usize = 500;

/// Must run before any window/monitor API call, otherwise hook coordinates
/// (physical) and screenshots/UIA rects (scaled) disagree on HiDPI screens.
pub fn enable_dpi_awareness() -> Result<()> {
    // SAFETY: process-wide setting with a constant argument.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .context("SetProcessDpiAwarenessContext (already set, or Windows < 10 1703)")
}

struct ComGuard;

impl ComGuard {
    fn init() -> Result<Self> {
        // SAFETY: paired with CoUninitialize in Drop on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .context("CoInitializeEx(MTA): call record() from a thread without an STA")?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: balanced with a successful CoInitializeEx.
        unsafe { CoUninitialize() }
    }
}

/// The editable field the user last clicked. Its value is sampled while the
/// recorder is idle, so text survives even when the *next* click clears the
/// field (e.g. a "Send" button) before we get to read it.
struct PendingField {
    element: IUIAutomationElement,
    value: FieldValue,
    info: ElementInfo,
    window: WindowInfo,
}

impl PendingField {
    fn poll(&mut self) {
        if let Some(v) = uia::editable_value(&self.element) {
            self.value.observe(v);
        }
    }

    /// Final value if it changed (empty string = the field was cleared).
    /// `fresh` re-reads the field; only safe when no click is in flight.
    fn change(&mut self, fresh: bool) -> Option<String> {
        if fresh {
            self.poll();
        }
        self.value
            .change()
            .map(|v| v.chars().take(MAX_STORED_TEXT).collect())
    }
}

/// Encodes and writes screenshots off the worker thread so a slow PNG
/// encode never delays handling of the next click.
struct ShotWriter {
    tx: Option<mpsc::Sender<(RgbaImage, PathBuf)>>,
    handle: Option<JoinHandle<Vec<String>>>,
}

impl ShotWriter {
    fn start() -> Result<Self> {
        let (tx, rx) = mpsc::channel::<(RgbaImage, PathBuf)>();
        let handle = thread::Builder::new()
            .name("sop-shot-writer".into())
            .spawn(move || {
                rx.into_iter()
                    .filter_map(|(img, path)| {
                        screen::save_png(&img, &path)
                            .err()
                            .map(|e| format!("{e:#}"))
                    })
                    .collect()
            })
            .context("spawning screenshot writer")?;
        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
        })
    }

    fn submit(&self, img: RgbaImage, path: PathBuf) -> Result<()> {
        self.tx
            .as_ref()
            .context("writer closed")?
            .send((img, path))
            .context("screenshot writer stopped")
    }

    /// Waits for pending writes; returns error messages.
    fn finish(&mut self) -> Vec<String> {
        self.tx = None;
        self.handle
            .take()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| vec!["screenshot writer panicked".into()])
            })
            .unwrap_or_default()
    }
}

struct Recorder<'a, F> {
    opts: &'a RecordOptions,
    on_event: F,
    uia: uia::Uia,
    writer: ShotWriter,
    session: Session,
    started: Instant,
    shot_seq: u32,
    pending: Option<PendingField>,
}

pub fn record(
    opts: RecordOptions,
    stop: StopFlag,
    on_event: impl FnMut(RecorderEvent<'_>),
) -> Result<Session> {
    let dir = &opts.session_dir;
    if dir.exists()
        && fs::read_dir(dir)
            .with_context(|| format!("reading {}", dir.display()))?
            .next()
            .is_some()
    {
        bail!(
            "{} is not empty; choose a new session directory",
            dir.display()
        );
    }
    fs::create_dir_all(dir.join("shots")).with_context(|| format!("creating {}", dir.display()))?;

    // Worker thread == caller thread. COM must outlive every UIA object, so
    // `_com` is declared first and dropped last.
    let _com = ComGuard::init()?;
    let mut rec = Recorder {
        opts: &opts,
        on_event,
        uia: uia::Uia::new()?,
        writer: ShotWriter::start()?,
        session: Session::new(opts.title.clone(), sop_core::Timestamp::now()),
        started: Instant::now(),
        shot_seq: 0,
        pending: None,
    };
    let ignored = screen::own_console_windows();
    let own_pid = std::process::id();
    rec.warm_up();

    let (tx, rx) = mpsc::channel();
    let hook = InputHook::start(tx)?;
    (rec.on_event)(RecorderEvent::Started {
        stop_hotkey: hook.hotkey_registered,
    });

    let deadline = opts.duration.map(|d| rec.started + d);
    let mut presses = 0usize;
    loop {
        if stop.load(Ordering::Relaxed)
            || deadline.is_some_and(|d| Instant::now() >= d)
            || opts.max_clicks.is_some_and(|m| presses >= m)
        {
            break;
        }
        if !hook.is_alive() {
            (rec.on_event)(RecorderEvent::Warning(
                "input hook stopped unexpectedly; ending recording".into(),
            ));
            break;
        }
        match rx.recv_timeout(FIELD_POLL) {
            Ok(HookEvent::StopHotkey) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Idle: no click in flight, so the field value is trustworthy.
                if let Some(p) = rec.pending.as_mut() {
                    p.poll();
                }
            }
            Ok(HookEvent::ButtonDown {
                button,
                pt,
                at,
                keys,
            }) => {
                let root = screen::root_window_at(pt);
                if let Some(w) = root
                    && (ignored.contains(&w) || screen::process_id(w) == own_pid)
                {
                    continue;
                }
                let at_ms = at.saturating_duration_since(rec.started).as_millis() as u64;
                rec.on_click(button, pt, at_ms, keys, root)?;
                presses += 1;
            }
        }
    }
    drop(hook);
    rec.finish()
}

impl<F: FnMut(RecorderEvent<'_>)> Recorder<'_, F> {
    /// Pays the one-time setup cost of UIA lookups and screen capture before
    /// recording starts, instead of on the user's first click. A cold first
    /// click was seen taking long enough on CI runners for the user to have
    /// typed into the field before we looked at it.
    fn warm_up(&self) {
        let mut p = POINT::default();
        // SAFETY: writes to a local out-parameter.
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            return;
        }
        let pt = Point { x: p.x, y: p.y };
        if let Some(el) = self.uia.element_at(pt) {
            let _ = uia::describe(&el);
            let _ = uia::editable_value(&el);
        }
        let _ = screen::capture_monitor_at(pt);
    }

    fn on_click(
        &mut self,
        button: sop_core::MouseButton,
        pt: Point,
        at_ms: u64,
        keys_at_click: u64,
        root: Option<HWND>,
    ) -> Result<()> {
        // The hook does not block the click, so the target app handles it in
        // parallel with us. Grab UIA + pixels immediately; most controls act
        // on button-up, which gives us a head start. The previous field's
        // value comes from idle polling, not a (possibly post-click) re-read.
        let element = self.uia.element_at(pt);
        let shot = self.screenshot(pt);
        let info = element.as_ref().map(uia::describe);
        let window = root.map(screen::window_info).unwrap_or_default();

        if let Some(mut field) = self.pending.take()
            && let Some(text) = field.change(false)
        {
            self.push(Step {
                at_ms,
                action: Action::EnterText { text },
                point: None,
                element: Some(field.info),
                window: field.window,
                screenshot: shot.clone(),
            });
        }

        if let (Some(el), Some(info)) = (&element, &info)
            && !info.is_password
            // Multi-line documents: values are whole documents, not inputs.
            && info.control != Some(ControlKind::Document)
            && let Some(first_read) = uia::editable_value(el)
        {
            // Compare the key count only after the read: a key pressed any
            // time up to now may already be in `first_read`.
            let typed_before_read = hook::key_count() != keys_at_click;
            self.pending = Some(PendingField {
                element: el.clone(),
                value: FieldValue::new(first_read, typed_before_read),
                info: info.clone(),
                window: window.clone(),
            });
        }

        self.push(Step {
            at_ms,
            action: Action::Click { button },
            point: Some(pt),
            element: info,
            window,
            screenshot: shot,
        });
        // Persist after every click so a crash or kill loses at most one step.
        self.session
            .save(&self.opts.session_dir)
            .context("saving session")
    }

    fn screenshot(&mut self, pt: Point) -> Option<Screenshot> {
        let result = screen::capture_monitor_at(pt).and_then(|cap| {
            self.shot_seq += 1;
            let file = format!("shots/{:04}.png", self.shot_seq);
            let shot = Screenshot {
                file: file.clone(),
                origin: cap.origin,
                width: cap.image.width(),
                height: cap.image.height(),
            };
            self.writer
                .submit(cap.image, self.opts.session_dir.join(&file))?;
            Ok(shot)
        });
        match result {
            Ok(s) => Some(s),
            Err(e) => {
                (self.on_event)(RecorderEvent::Warning(format!("screenshot failed: {e:#}")));
                None
            }
        }
    }

    fn push(&mut self, step: Step) {
        (self.on_event)(RecorderEvent::Step(&step));
        self.session.steps.push(step);
    }

    fn finish(mut self) -> Result<Session> {
        // Text typed into the last field before stopping. No click is in
        // flight now, so a fresh read is safe.
        if let Some(mut field) = self.pending.take()
            && let Some(text) = field.change(true)
        {
            let center = field.info.bounds.map_or(Point::default(), |b| Point {
                x: (b.left + b.right) / 2,
                y: (b.top + b.bottom) / 2,
            });
            let shot = self.screenshot(center);
            let at_ms = self.started.elapsed().as_millis() as u64;
            self.push(Step {
                at_ms,
                action: Action::EnterText { text },
                point: None,
                element: Some(field.info),
                window: field.window,
                screenshot: shot,
            });
        }

        // All PNGs must be on disk before orphans are deleted.
        for err in self.writer.finish() {
            (self.on_event)(RecorderEvent::Warning(format!(
                "screenshot not saved: {err}"
            )));
        }

        // SAFETY: trivial getter.
        let double_click_ms = u64::from(unsafe { GetDoubleClickTime() });
        let steps = std::mem::take(&mut self.session.steps);
        let (steps, orphaned) = normalize(
            steps,
            NormalizeOptions {
                double_click_ms,
                ..Default::default()
            },
        );
        for file in orphaned {
            let _ = fs::remove_file(self.opts.session_dir.join(file));
        }
        self.session.steps = steps;
        // Drop references to screenshots that failed to write.
        let dir = self.opts.session_dir.clone();
        for step in &mut self.session.steps {
            if step
                .screenshot
                .as_ref()
                .is_some_and(|s| !dir.join(&s.file).exists())
            {
                step.screenshot = None;
            }
        }
        self.session.ended_at = Some(sop_core::Timestamp::now());
        self.session
            .save(&self.opts.session_dir)
            .context("saving session")?;
        Ok(self.session)
    }
}
