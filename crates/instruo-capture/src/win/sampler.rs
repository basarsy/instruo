//! Reads the value of the field the user last clicked on its own thread.
//!
//! The worker thread is busy for a while after each click (UI Automation
//! lookups, a screenshot, saving the session); the first click into an app
//! can take over a second while UI Automation connects to it. If the value
//! were only read while the worker is idle, text typed during that time and
//! then cleared by the next click (a "Send" button) would never be seen.
//!
//! The sampler keeps the field's latest value only until the next mouse
//! press: a read counts only if no press happened by the time it completed
//! ([`hook::clicks`] unchanged). After that the value is frozen, so the
//! worker can settle the field however late it handles that press.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use windows::Win32::UI::Accessibility::IUIAutomationElement;

use super::{ComGuard, hook, uia};

/// How often the tracked field is read until the next press.
const INTERVAL: Duration = Duration::from_millis(30);
/// How long dropping the sampler waits for a read in progress (a hung app
/// can block one until UI Automation times out).
const STOP_WAIT: Duration = Duration::from_millis(300);

/// UI Automation element shared with the sampler thread.
struct Element(IUIAutomationElement);

// SAFETY: windows-rs does not mark COM interfaces Send/Sync because that
// depends on the apartment. Both threads that touch an `Element` (the
// worker and the sampler) are in the multithreaded apartment (`ComGuard`),
// where interface pointers may be used from any thread without marshaling,
// and UIA client-side element proxies are free-threaded.
unsafe impl Send for Element {}
// SAFETY: as above.
unsafe impl Sync for Element {}

#[derive(Default)]
struct State {
    /// Bumped on every `watch`/`clear`, so a slow read of a previous field
    /// is never taken for the current one.
    generation: u64,
    /// The tracked field.
    element: Option<Arc<Element>>,
    /// The press that selected it; set together with `element`.
    seq: Option<u64>,
    /// Latest value read before the next press.
    latest: Option<String>,
}

impl State {
    /// Records `value`, read for `generation`, if that field is still the
    /// target and no press newer than the one that selected it happened by
    /// the time the read completed (`clicks_now`).
    fn offer(&mut self, generation: u64, clicks_now: u64, value: String) -> bool {
        let current = self.generation == generation && self.seq == Some(clicks_now);
        if current {
            self.latest = Some(value);
        }
        current
    }
}

pub struct FieldSampler {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FieldSampler {
    /// Fails if the thread cannot start or join the COM apartment: without
    /// it, typed text would be lost silently.
    pub fn start() -> Result<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<()>>(1);
        let handle = {
            let (state, stop) = (state.clone(), stop.clone());
            thread::Builder::new()
                .name("instruo-field-sampler".into())
                .spawn(move || {
                    let _com = match ComGuard::init() {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));
                    run(&state, &stop);
                })
                .context("spawning field sampler")?
        };
        ready_rx
            .recv()
            .map_err(|_| anyhow!("field sampler exited during startup"))?
            .context("starting field sampler")?;
        Ok(Self {
            state,
            stop,
            handle: Some(handle),
        })
    }

    /// Starts tracking `element`, selected by press number `seq`, seeded
    /// with the worker's own read of it.
    pub fn watch(&self, element: &IUIAutomationElement, seq: u64, value: String) {
        if let Ok(mut s) = self.state.lock() {
            s.generation += 1;
            s.element = Some(Arc::new(Element(element.clone())));
            s.seq = Some(seq);
            s.latest = Some(value);
        }
    }

    /// Stops tracking any field.
    pub fn clear(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.generation += 1;
            s.element = None;
            s.seq = None;
            s.latest = None;
        }
    }

    /// The tracked field's value as last read before the next press.
    pub fn latest(&self) -> Option<String> {
        self.state.lock().ok()?.latest.clone()
    }
}

impl Drop for FieldSampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            // Join only if the thread finishes promptly; a read blocked by a
            // hung app must not hold up the end of the recording. The
            // thread exits by itself once that read returns.
            let deadline = Instant::now() + STOP_WAIT;
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

fn run(state: &Mutex<State>, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let target = state.lock().ok().and_then(|s| {
            s.element
                .clone()
                .zip(s.seq)
                .map(|(e, seq)| (s.generation, e, seq))
        });
        // Nothing to do once the next press happened: the value is frozen.
        if let Some((generation, element, seq)) = target
            && hook::clicks() == seq
            // `editable_value` refuses password fields.
            && let Some(value) = uia::editable_value(&element.0)
        {
            let clicks_now = hook::clicks();
            if let Ok(mut s) = state.lock() {
                s.offer(generation, clicks_now, value);
            }
        }
        thread::sleep(INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state tracking a field selected by press `seq`. `offer` does not
    /// touch the element, so none is needed (and none can exist without COM).
    fn tracking(seq: u64) -> State {
        State {
            generation: 7,
            element: None,
            seq: Some(seq),
            latest: Some(String::new()),
        }
    }

    #[test]
    fn reads_before_the_next_press_are_kept() {
        let mut s = tracking(3);
        assert!(s.offer(7, 3, "PN-1234".into()));
        assert_eq!(s.latest.as_deref(), Some("PN-1234"));
    }

    #[test]
    fn a_read_completed_after_the_next_press_is_discarded() {
        // Save went down while the read was in flight: it may show the
        // cleared field.
        let mut s = tracking(3);
        s.offer(7, 3, "PN-1234".into());
        assert!(!s.offer(7, 4, String::new()));
        assert_eq!(s.latest.as_deref(), Some("PN-1234"));
    }

    #[test]
    fn a_read_of_a_previous_field_is_discarded() {
        let mut s = tracking(3);
        assert!(!s.offer(6, 3, "other".into()));
        assert_eq!(s.latest.as_deref(), Some(""));
    }
}
