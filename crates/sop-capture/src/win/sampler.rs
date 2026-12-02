//! Samples the value of the field the user last clicked on its own thread.
//!
//! The worker thread is busy for a while after each click (UI Automation
//! lookups, a screenshot, saving the session). The first click into an app
//! can take over a second while UI Automation connects to it. If the value
//! were only read while the worker is idle, text typed during that time and
//! then cleared by the next click (a "Send" button) would never be seen.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use windows::Win32::UI::Accessibility::IUIAutomationElement;

use super::{ComGuard, uia};

/// How often the tracked field is read.
const INTERVAL: Duration = Duration::from_millis(30);
/// Samples kept per field; older ones are never needed.
const KEEP: usize = 64;

/// A value and when the read that produced it *completed*. A read that
/// started before a click but finished after it may already show the effect
/// of that click, so only completion times are safe to compare.
type Sample = (Instant, String);

/// The latest sample completed strictly before `t`.
fn latest_before(samples: &[Sample], t: Instant) -> Option<&str> {
    samples
        .iter()
        .filter(|(done, _)| *done < t)
        .max_by_key(|(done, _)| *done)
        .map(|(_, v)| v.as_str())
}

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
    /// is never recorded as a sample of the current one.
    generation: u64,
    element: Option<Arc<Element>>,
    samples: Vec<Sample>,
}

pub struct FieldSampler {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FieldSampler {
    pub fn start() -> Result<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let (state, stop) = (state.clone(), stop.clone());
            thread::Builder::new()
                .name("sop-field-sampler".into())
                .spawn(move || run(&state, &stop))
                .context("spawning field sampler")?
        };
        Ok(Self {
            state,
            stop,
            handle: Some(handle),
        })
    }

    /// Starts tracking `element`, seeded with the worker's own read of it
    /// (completed at `read_done`), so there is always a baseline sample.
    pub fn watch(&self, element: &IUIAutomationElement, read_done: Instant, value: String) {
        if let Ok(mut s) = self.state.lock() {
            s.generation += 1;
            s.element = Some(Arc::new(Element(element.clone())));
            s.samples = vec![(read_done, value)];
        }
    }

    /// Stops tracking any field.
    pub fn clear(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.generation += 1;
            s.element = None;
            s.samples.clear();
        }
    }

    /// The tracked field's value as last read before `t` (e.g. the moment
    /// the next click went down).
    pub fn value_before(&self, t: Instant) -> Option<String> {
        let s = self.state.lock().ok()?;
        latest_before(&s.samples, t).map(str::to_owned)
    }
}

impl Drop for FieldSampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn run(state: &Mutex<State>, stop: &AtomicBool) {
    // The element proxies belong to the MTA; without it no read can work.
    let Ok(_com) = ComGuard::init() else {
        return;
    };
    while !stop.load(Ordering::Relaxed) {
        let target = state
            .lock()
            .ok()
            .and_then(|s| s.element.clone().map(|e| (s.generation, e)));
        if let Some((generation, element)) = target
            // `editable_value` refuses password fields.
            && let Some(value) = uia::editable_value(&element.0)
        {
            let done = Instant::now();
            if let Ok(mut s) = state.lock()
                && s.generation == generation
            {
                if s.samples.len() >= KEEP {
                    s.samples.remove(0);
                }
                s.samples.push((done, value));
            }
        }
        thread::sleep(INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_latest_read_completed_before_the_click() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let samples = vec![
            (at(0), String::new()),
            (at(100), "PN-1234".to_string()),
            // Completed after the click: may already show the cleared field.
            (at(300), String::new()),
        ];
        assert_eq!(latest_before(&samples, at(250)), Some("PN-1234"));
        assert_eq!(latest_before(&samples, at(50)), Some(""));
        assert_eq!(latest_before(&samples, at(0)), None);
    }

    #[test]
    fn order_of_samples_does_not_matter() {
        let t0 = Instant::now();
        let samples = vec![
            (t0 + Duration::from_millis(20), "b".to_string()),
            (t0 + Duration::from_millis(10), "a".to_string()),
        ];
        assert_eq!(
            latest_before(&samples, t0 + Duration::from_millis(30)),
            Some("b")
        );
    }
}
