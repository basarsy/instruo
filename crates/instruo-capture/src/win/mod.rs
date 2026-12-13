mod field;
mod hook;
pub mod ocr;
mod sampler;
mod screen;
mod uia;

use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::{atomic::Ordering, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use image::RgbaImage;
use instruo_core::{
    Action, ControlKind, ElementInfo, Point, SESSION_FILE, Screenshot, Session, Step, WindowInfo,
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

use crate::{RecordOptions, RecorderEvent, StopFlag, lookup};
use field::FieldValue;
use hook::{HookEvent, InputHook};
use sampler::FieldSampler;

/// How often the idle worker checks the stop conditions.
const TICK: Duration = Duration::from_millis(50);
/// A click handled later than this after it happened may have given the
/// user time to start typing, so the field value read then is not trusted
/// as the field's original value. People rarely type within 150 ms of
/// clicking; a warm recorder handles a click well within it.
const LATE_READ: Duration = Duration::from_millis(150);
/// Stored typed text is capped; comparisons use the full value.
const MAX_STORED_TEXT: usize = 500;
/// While per-click saves keep failing, repeat the warning every this many
/// clicks.
const SAVE_WARNING_EVERY: u32 = 10;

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

/// The editable field the user last clicked. Its value is sampled on a
/// separate thread ([`FieldSampler`]), so text survives even when the *next*
/// click clears the field (e.g. a "Send" button) before we get to read it.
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

/// Per-phase timing of one click, reported as [`RecorderEvent::Trace`] when
/// the `INSTRUO_TRACE_TIMING` environment variable is set. Makes an
/// intermittent slow click explain itself in a log.
struct Timing {
    on: bool,
    at: Instant,
    start: Instant,
    last: Instant,
    phases: Vec<(&'static str, Duration)>,
}

impl Timing {
    fn new(on: bool, at: Instant) -> Self {
        let now = Instant::now();
        Self {
            on,
            at,
            start: now,
            last: now,
            phases: Vec::new(),
        }
    }

    fn mark(&mut self, phase: &'static str) {
        if self.on {
            let now = Instant::now();
            self.phases.push((phase, now - self.last));
            self.last = now;
        }
    }

    fn report(&self, click: u64) -> Option<String> {
        self.on.then(|| {
            let ms = |d: Duration| d.as_millis();
            let phases: Vec<String> = self
                .phases
                .iter()
                .map(|(p, d)| format!("{p} {}", ms(*d)))
                .collect();
            format!(
                "click {click}: queued {} ms, then {} (ms)",
                ms(self.start.saturating_duration_since(self.at)),
                phases.join(", ")
            )
        })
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
            .name("instruo-shot-writer".into())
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
    /// Consecutive clicks whose session save failed (0 = saved).
    unsaved_clicks: u32,
    /// Keeps reading the pending field while this thread is busy.
    sampler: FieldSampler,
    /// Report per-click timing (`INSTRUO_TRACE_TIMING`).
    trace: bool,
    /// Windows whose content already got a settled lookup: an app builds
    /// its UI Automation tree once per content window (see `crate::lookup`),
    /// so the retry runs at most once per window.
    settled_windows: HashSet<isize>,
    /// The checkbox clicked last and the index of its step. Its state is read
    /// when the user moves on, like a field's typed text: the click itself is
    /// handled by the app in parallel, so a read right away can come too early.
    pending_checkbox: Option<(IUIAutomationElement, usize)>,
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
        session: Session::new(opts.title.clone(), instruo_core::Timestamp::now()),
        started: Instant::now(),
        shot_seq: 0,
        pending: None,
        unsaved_clicks: 0,
        sampler: FieldSampler::start()?,
        trace: std::env::var_os("INSTRUO_TRACE_TIMING").is_some(),
        settled_windows: HashSet::new(),
        pending_checkbox: None,
    };
    let ignored = screen::own_console_windows();
    let own_pid = std::process::id();
    // Before the hook goes in and the clock starts: no click can be missed
    // or delayed by it, and it does not eat into `--duration`.
    rec.warm_up();
    rec.started = Instant::now();
    rec.session.started_at = instruo_core::Timestamp::now();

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
        match rx.recv_timeout(TICK) {
            Ok(HookEvent::StopHotkey) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            // The pending field is read by the sampler thread.
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(HookEvent::ButtonDown {
                button,
                pt,
                at,
                seq,
            }) => {
                let root = screen::root_window_at(pt);
                if let Some(w) = root
                    && (ignored.contains(&w)
                        || screen::process_id(w) == own_pid
                        || crate::filter::ignored(screen::process_id(w), opts.ignore_process))
                {
                    continue;
                }
                rec.on_click(button, pt, at, seq, root);
                presses += 1;
            }
        }
    }
    drop(hook);
    rec.finish()
}

impl<F: FnMut(RecorderEvent<'_>)> Recorder<'_, F> {
    /// Pays the in-process setup cost of UIA lookups and screen capture
    /// before recording starts, instead of on the user's first click. (The
    /// per-app UIA connection is still made on the first click into each
    /// app; [`LATE_READ`] covers that.)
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

    /// Repeats a lookup that returned a stand-in for an unbuilt tree (see
    /// `crate::lookup`) until a different element comes back, for at most
    /// [`lookup::RETRY_BUDGET`]. Keeps the first answer when nothing
    /// changes: a click on a page's empty background looks the same. Chromium
    /// was observed to go straight from the stand-in pane to the clicked
    /// element. Returns the element, the time spent waiting and the tries.
    ///
    /// The screenshot is taken after this, so on this one click it can show
    /// up to ~600 ms more of the click's effect; reading the field's value
    /// early matters more.
    fn settle_lookup(
        &self,
        pt: Point,
        first: IUIAutomationElement,
    ) -> (IUIAutomationElement, Duration, u32) {
        let start = Instant::now();
        let mut tries = 0;
        while start.elapsed() < lookup::RETRY_BUDGET {
            std::thread::sleep(lookup::RETRY_INTERVAL);
            tries += 1;
            if let Some(again) = self.uia.element_at(pt)
                && !self.uia.same_element(&first, &again)
            {
                return (again, start.elapsed(), tries);
            }
        }
        (first, start.elapsed(), tries)
    }

    fn on_click(
        &mut self,
        button: instruo_core::MouseButton,
        pt: Point,
        at: Instant,
        seq: u64,
        root: Option<HWND>,
    ) {
        let at_ms = at.saturating_duration_since(self.started).as_millis() as u64;
        let mut timing = Timing::new(self.trace, at);
        // The hook does not block the click, so the target app handles it in
        // parallel with us. Grab UIA + pixels immediately; most controls act
        // on button-up, which gives us a head start. The previous field's
        // value comes from the sampler as of this click, not a (possibly
        // post-click) re-read.
        let mut element = self.uia.element_at(pt);
        // Time spent deliberately waiting for an app to build its tree; it
        // does not count towards a late read (nobody types that fast).
        let mut settle_wait = Duration::ZERO;
        if let Some(el) = &element
            && let Some((hit, hit_rect)) = screen::child_window_at(pt)
            && !self.settled_windows.contains(&(hit.0 as isize))
            && lookup::looks_unbuilt(uia::is_container(el), uia::bounds(el), Some(hit_rect))
        {
            self.settled_windows.insert(hit.0 as isize);
            let (settled, waited, tries) = self.settle_lookup(pt, el.clone());
            if self.trace {
                let still = if uia::is_container(&settled) {
                    ", still a pane or document"
                } else {
                    ""
                };
                (self.on_event)(RecorderEvent::Trace(format!(
                    "click {seq}: first lookup in a new window retried {tries} time(s) over {} ms{still}",
                    waited.as_millis()
                )));
            }
            element = Some(settled);
            settle_wait = waited;
        }
        timing.mark("element");
        // The clicked field's value is read first, before the slower
        // screenshot and property reads, so the user has had as little time
        // as possible to type into it.
        let first_read = element.as_ref().and_then(uia::editable_value);
        let read_was_late = at.elapsed().saturating_sub(settle_wait) > LATE_READ;
        timing.mark("value");
        // Before this click can act on it (it may hit the same checkbox).
        self.settle_checkbox();
        timing.mark("checkbox");

        // Settle the previous field, then hand the new one to the sampler
        // right away: the rest of this click can take over a second (first
        // click into an app), and text typed meanwhile must still be seen.
        let mut prev = self.pending.take();
        if let Some(p) = prev.as_mut()
            && let Some(v) = self.sampler.latest()
        {
            p.value.observe(v);
        }
        match (&element, &first_read) {
            // Documents are whole files, not inputs (see below): not tracked.
            (Some(el), Some(v)) if !uia::is_document(el) => self.sampler.watch(el, seq, v.clone()),
            _ => self.sampler.clear(),
        }

        let shot = self.screenshot(pt);
        timing.mark("screenshot");
        let info = element.as_ref().map(uia::describe);
        timing.mark("describe");
        let window = root.map(screen::window_info).unwrap_or_default();
        timing.mark("window");

        // A repeat click on the field being tracked (e.g. a double-click to
        // select a word) keeps its last value read before this click as the trusted
        // baseline.
        let repeat_baseline = prev
            .as_ref()
            .zip(element.as_ref())
            .filter(|(p, el)| self.uia.same_element(&p.element, el))
            .map(|(p, _)| p.value.last_seen().to_owned());

        if let Some(mut field) = prev
            && let Some(text) = field.change(false)
        {
            self.push(Step {
                at_ms,
                action: Action::EnterText { text },
                point: None,
                element: Some(field.info),
                window: field.window,
                screenshot: shot.clone(),
                text: None,
                manual_redactions: Vec::new(),
            });
        }

        if let (Some(el), Some(info)) = (&element, &info)
            && !info.is_password
            // Multi-line documents: values are whole documents, not inputs.
            && info.control != Some(ControlKind::Document)
            && let Some(first_read) = first_read
        {
            let value = match repeat_baseline {
                Some(b) => FieldValue::with_baseline(b, first_read),
                None => FieldValue::new(first_read, read_was_late),
            };
            self.pending = Some(PendingField {
                element: el.clone(),
                value,
                info: info.clone(),
                window: window.clone(),
            });
        } else {
            // Not a tracked input after all (password, document).
            self.sampler.clear();
        }

        let checkbox = element
            .as_ref()
            .filter(|_| {
                info.as_ref().and_then(|i| i.control.as_ref()) == Some(&ControlKind::CheckBox)
            })
            .cloned();
        self.push(Step {
            at_ms,
            action: Action::Click { button },
            point: Some(pt),
            element: info,
            window,
            screenshot: shot,
            text: None,
            manual_redactions: Vec::new(),
        });
        self.pending_checkbox = checkbox.map(|el| (el, self.session.steps.len() - 1));
        // Persist after every click so a crash or kill loses at most one step.
        // A failed save (disk full, antivirus lock) must not end the
        // recording: the steps are still in memory, and `finish` retries and
        // falls back to another folder rather than lose them.
        match self.session.save(&self.opts.session_dir) {
            Ok(()) if self.unsaved_clicks > 0 => {
                self.unsaved_clicks = 0;
                (self.on_event)(RecorderEvent::Warning(
                    "saving the session works again".into(),
                ));
            }
            Ok(()) => {}
            Err(e) => {
                self.unsaved_clicks += 1;
                // Repeat now and then so the warning does not scroll away.
                if self.unsaved_clicks % SAVE_WARNING_EVERY == 1 {
                    (self.on_event)(RecorderEvent::Warning(format!(
                        "could not save {} ({e}); {} click(s) only in memory, still recording",
                        self.opts.session_dir.join(SESSION_FILE).display(),
                        self.unsaved_clicks,
                    )));
                }
            }
        }
        timing.mark("save");
        if let Some(line) = timing.report(seq) {
            (self.on_event)(RecorderEvent::Trace(line));
        }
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

    /// Records whether the checkbox clicked last ended up ticked.
    fn settle_checkbox(&mut self) {
        if let Some((el, i)) = self.pending_checkbox.take()
            && let Some(state) = uia::toggle_state(&el)
            && let Some(info) = self
                .session
                .steps
                .get_mut(i)
                .and_then(|s| s.element.as_mut())
        {
            info.checked = Some(state);
        }
    }

    fn push(&mut self, step: Step) {
        (self.on_event)(RecorderEvent::Step(&step));
        self.session.steps.push(step);
    }

    fn finish(mut self) -> Result<Session> {
        self.settle_checkbox();
        // Text typed into the last field before stopping. No click is in
        // flight now, so a fresh read is safe; the sampler's latest value
        // stands in if that read fails.
        let mut last = self.pending.take();
        if let Some(f) = last.as_mut()
            && let Some(v) = self.sampler.latest()
        {
            f.value.observe(v);
        }
        self.sampler.clear();
        if let Some(mut field) = last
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
                text: None,
                manual_redactions: Vec::new(),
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
        self.session.ended_at = Some(instruo_core::Timestamp::now());
        self.save_final()?;
        Ok(self.session)
    }

    /// Saves the finished session. Transient failures (an antivirus lock)
    /// get a few retries; if the folder stays unwritable the steps are
    /// saved to a rescue folder, so the recording is never lost silently.
    fn save_final(&mut self) -> Result<()> {
        let dir = &self.opts.session_dir;
        let mut last = None;
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(500));
            }
            match self.session.save(dir) {
                Ok(()) => return Ok(()),
                Err(e) => last = Some(e),
            }
        }
        let err = last.map_or_else(|| "unknown error".to_string(), |e| e.to_string());
        let target = dir.join(SESSION_FILE);
        let rescue = std::env::temp_dir()
            .join("instruo-rescue")
            .join(instruo_core::local_stamp_now());
        match fs::create_dir_all(&rescue).and_then(|()| self.session.save(&rescue)) {
            Ok(()) => bail!(
                "could not save {} ({err}). The steps were saved to {} instead; \
                 copy that file to {} to export this recording.",
                target.display(),
                rescue.join(SESSION_FILE).display(),
                target.display(),
            ),
            Err(e2) => bail!(
                "could not save {} ({err}), nor a rescue copy in {} ({e2}); \
                 the steps of this recording are lost",
                target.display(),
                rescue.display(),
            ),
        }
    }
}
