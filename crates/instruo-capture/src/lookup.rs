//! When the first lookup of a click must be repeated.
//!
//! Chromium-based apps (Edge, Chrome, Teams, Electron apps) build their UI
//! Automation tree only when first asked about a point in their content. The
//! answer to that first question is a pane covering the whole page; the real
//! element is there a few milliseconds later. So on the first click into a
//! window, a lookup that returns a large pane or document is repeated briefly.

use std::time::Duration;

use instruo_core::Rect;

/// Pause between repeated lookups.
#[cfg_attr(not(windows), allow(dead_code))]
pub const RETRY_INTERVAL: Duration = Duration::from_millis(10);
/// How long to keep repeating. A time budget, not a count: Windows sleeps in
/// ~15 ms ticks, so 20 tries of 10 ms took 280 ms. Trees were ready after
/// 5-40 ms on a desktop and usually about 70 ms on a CI runner, but one runner
/// was still not ready after 280 ms; slower managed laptops get headroom too.
/// The retry runs once per content window, so the bound costs nothing on
/// other clicks.
#[cfg_attr(not(windows), allow(dead_code))]
pub const RETRY_BUDGET: Duration = Duration::from_millis(600);

/// Whether `element` (a pane or document when `container`) looks like the
/// stand-in for a page whose tree is not built yet: it covers at least half
/// of `window`, the innermost window under the click (for a browser, the
/// page's own window, so pages embedded in a larger window are covered too).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn looks_unbuilt(container: bool, element: Option<Rect>, window: Option<Rect>) -> bool {
    let (Some(el), Some(win)) = (element, window) else {
        return false;
    };
    let area = |r: Rect| i64::from(r.width().max(0)) * i64::from(r.height().max(0));
    container && el.intersect(&win).is_some_and(|i| area(i) * 2 >= area(win))
}

#[cfg(test)]
mod tests {
    use super::looks_unbuilt;
    use instruo_core::Rect;

    const WIN: Rect = Rect {
        left: 80,
        top: 60,
        right: 840,
        bottom: 580,
    };

    #[test]
    fn page_sized_pane_is_unbuilt() {
        // Measured: Edge's first answer, a pane over the whole client area.
        let pane = Rect {
            left: 88,
            top: 91,
            right: 832,
            bottom: 572,
        };
        assert!(looks_unbuilt(true, Some(pane), Some(WIN)));
    }

    #[test]
    fn the_field_itself_is_not() {
        let field = Rect {
            left: 220,
            top: 183,
            right: 700,
            bottom: 224,
        };
        assert!(!looks_unbuilt(false, Some(field), Some(WIN)));
    }

    #[test]
    fn small_container_is_not() {
        let toolbar = Rect {
            left: 80,
            top: 60,
            right: 840,
            bottom: 100,
        };
        assert!(!looks_unbuilt(true, Some(toolbar), Some(WIN)));
    }

    #[test]
    fn unknown_bounds_are_not() {
        assert!(!looks_unbuilt(true, None, Some(WIN)));
        assert!(!looks_unbuilt(true, Some(WIN), None));
    }
}
