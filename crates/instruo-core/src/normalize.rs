//! Post-processing that turns a raw event stream into readable steps.

use crate::model::{Action, Step};

#[derive(Debug, Clone, Copy)]
pub struct NormalizeOptions {
    /// System double-click time (`GetDoubleClickTime`), in ms.
    pub double_click_ms: u64,
    /// Max cursor travel, in pixels, between the two clicks of a double-click.
    pub double_click_slop: i32,
}

impl Default for NormalizeOptions {
    fn default() -> Self {
        Self {
            double_click_ms: 500,
            double_click_slop: 4,
        }
    }
}

/// Collapses click pairs into double-clicks. Returns the normalized steps
/// plus the screenshot files that are no longer referenced, so the caller
/// can delete them.
pub fn normalize(steps: Vec<Step>, opts: NormalizeOptions) -> (Vec<Step>, Vec<String>) {
    let mut out: Vec<Step> = Vec::with_capacity(steps.len());
    let mut orphaned = Vec::new();

    for step in steps {
        if let Some(prev) = out.last_mut()
            && is_second_click(prev, &step, opts)
        {
            let Action::Click { button } = prev.action else {
                unreachable!()
            };
            prev.action = Action::DoubleClick { button };
            // Keep the first screenshot: it shows the state the user acted on.
            if let Some(shot) = step.screenshot
                && prev.screenshot.as_ref().map(|s| &s.file) != Some(&shot.file)
            {
                orphaned.push(shot.file);
            }
            continue;
        }
        out.push(step);
    }
    // A file may still be used by another step (EnterText shares the
    // screenshot of the click that followed it).
    orphaned.retain(|f| {
        !out.iter()
            .any(|s| s.screenshot.as_ref().is_some_and(|x| &x.file == f))
    });
    (out, orphaned)
}

fn is_second_click(prev: &Step, next: &Step, opts: NormalizeOptions) -> bool {
    let (Action::Click { button: a }, Action::Click { button: b }) = (&prev.action, &next.action)
    else {
        return false;
    };
    let (Some(p), Some(q)) = (prev.point, next.point) else {
        return false;
    };
    a == b
        && next.at_ms.saturating_sub(prev.at_ms) <= opts.double_click_ms
        && (p.x - q.x).abs() <= opts.double_click_slop
        && (p.y - q.y).abs() <= opts.double_click_slop
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MouseButton, Point, Screenshot, WindowInfo};

    fn click(at_ms: u64, x: i32, shot: &str) -> Step {
        Step {
            at_ms,
            action: Action::Click {
                button: MouseButton::Left,
            },
            point: Some(Point { x, y: 10 }),
            element: None,
            window: WindowInfo::default(),
            screenshot: Some(Screenshot {
                file: shot.into(),
                origin: Point::default(),
                width: 1,
                height: 1,
            }),
            text: None,
            manual_redactions: Vec::new(),
        }
    }

    #[test]
    fn merges_fast_nearby_clicks() {
        let (steps, orphaned) = normalize(
            vec![click(0, 10, "a"), click(200, 12, "b")],
            NormalizeOptions::default(),
        );
        assert_eq!(steps.len(), 1);
        assert!(matches!(steps[0].action, Action::DoubleClick { .. }));
        assert_eq!(orphaned, vec!["b".to_string()]);
    }

    #[test]
    fn keeps_slow_or_distant_clicks() {
        let opts = NormalizeOptions::default();
        assert_eq!(
            normalize(vec![click(0, 10, "a"), click(900, 10, "b")], opts)
                .0
                .len(),
            2
        );
        assert_eq!(
            normalize(vec![click(0, 10, "a"), click(100, 50, "b")], opts)
                .0
                .len(),
            2
        );
    }

    #[test]
    fn triple_click_is_double_plus_single() {
        let (steps, _) = normalize(
            vec![click(0, 10, "a"), click(100, 10, "b"), click(200, 10, "c")],
            NormalizeOptions::default(),
        );
        assert_eq!(steps.len(), 2);
        assert!(matches!(steps[1].action, Action::Click { .. }));
    }

    #[test]
    fn shared_screenshot_is_not_orphaned() {
        let mut typed = click(150, 10, "b");
        typed.action = Action::EnterText { text: "x".into() };
        let (steps, orphaned) = normalize(
            vec![click(0, 10, "a"), typed, click(160, 10, "b")],
            NormalizeOptions::default(),
        );
        assert_eq!(steps.len(), 3);
        assert!(orphaned.is_empty());
    }
}
