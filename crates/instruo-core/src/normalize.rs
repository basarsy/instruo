//! Post-processing that turns a raw event stream into readable steps.

use crate::model::{Action, MouseButton, Step};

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

/// Collapses click pairs into double-clicks, and a click into a field into
/// the text then typed into it. Returns the normalized steps
/// plus the screenshot files that are no longer referenced, so the caller
/// can delete them.
pub fn normalize(steps: Vec<Step>, opts: NormalizeOptions) -> (Vec<Step>, Vec<String>) {
    let mut out: Vec<Step> = Vec::with_capacity(steps.len());
    let mut orphaned = Vec::new();

    for mut step in steps {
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
        // "Type … into the X field" already says where; the click step only
        // repeated it. The typed step keeps its own screenshot, which shows
        // the field with the text in it, unless that screenshot (taken at the
        // next click, e.g. on another monitor) misses the field.
        if let Some(click) = out.pop_if(|prev| is_click_before_typing(prev, &step))
            && let Some(shot) = click.screenshot
        {
            if shows_field(&step) {
                orphaned.push(shot.file);
            } else if let Some(missed) = step.screenshot.replace(shot) {
                orphaned.push(missed.file);
            }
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

/// A plain left click into a field directly followed by the text typed into
/// that same field.
fn is_click_before_typing(prev: &Step, next: &Step) -> bool {
    matches!(
        prev.action,
        Action::Click {
            button: MouseButton::Left
        }
    ) && matches!(next.action, Action::EnterText { .. })
        && prev.element.is_some()
        && prev.element == next.element
        && prev.window == next.window
}

/// Whether the step's screenshot contains its element. A step without
/// element bounds counts as shown: there is nothing to check against.
fn shows_field(step: &Step) -> bool {
    match (
        &step.screenshot,
        step.element.as_ref().and_then(|e| e.bounds),
    ) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(shot), Some(b)) => shot.screen_rect().intersect(&b) == Some(b),
    }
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
    use crate::model::{
        ControlKind, ElementInfo, MouseButton, Point, Rect, Screenshot, WindowInfo,
    };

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

    fn field(mut step: Step, name: &str) -> Step {
        step.element = Some(ElementInfo {
            name: name.into(),
            control: Some(ControlKind::Edit),
            ..Default::default()
        });
        step
    }

    fn typed(at_ms: u64, name: &str, shot: &str) -> Step {
        let mut s = field(click(at_ms, 10, shot), name);
        s.action = Action::EnterText { text: "x".into() };
        s.point = None;
        s
    }

    #[test]
    fn click_into_field_merges_with_the_text_typed_into_it() {
        let (steps, orphaned) = normalize(
            vec![
                field(click(0, 10, "a"), "Part number"),
                typed(2000, "Part number", "b"),
                click(2000, 300, "b"),
            ],
            NormalizeOptions::default(),
        );
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].action, Action::EnterText { text: "x".into() });
        // The typed step's screenshot shows the field with the text in it.
        assert_eq!(steps[0].screenshot.as_ref().unwrap().file, "b");
        assert_eq!(orphaned, vec!["a".to_string()]);
    }

    #[test]
    fn merged_step_keeps_the_click_screenshot_when_the_typed_one_misses_the_field() {
        // Typed into a field, then clicked on another monitor: the typed
        // step's screenshot (taken at that next click) does not show the field.
        let bounds = Rect {
            left: 10,
            top: 10,
            right: 50,
            bottom: 30,
        };
        let shot = |file: &str, x: i32| Screenshot {
            file: file.into(),
            origin: Point { x, y: 0 },
            width: 100,
            height: 100,
        };
        let mut first = field(click(0, 10, "a"), "Part number");
        first.screenshot = Some(shot("a", 0));
        let mut text = typed(2000, "Part number", "b");
        text.screenshot = Some(shot("b", 5000));
        for s in [&mut first, &mut text] {
            s.element.as_mut().unwrap().bounds = Some(bounds);
        }
        let mut next = click(2000, 5050, "b");
        next.screenshot = Some(shot("b", 5000));
        let (steps, orphaned) = normalize(vec![first, text, next], NormalizeOptions::default());
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].screenshot.as_ref().unwrap().file, "a");
        // "b" still belongs to the next click.
        assert!(orphaned.is_empty());
    }

    #[test]
    fn click_stays_when_the_text_was_typed_into_another_field() {
        let (steps, _) = normalize(
            vec![
                field(click(0, 10, "a"), "Part number"),
                typed(2000, "Comment", "b"),
            ],
            NormalizeOptions::default(),
        );
        assert_eq!(steps.len(), 2);
    }

    #[test]
    fn only_a_plain_left_click_merges_with_typed_text() {
        for action in [
            Action::Click {
                button: MouseButton::Right,
            },
            Action::DoubleClick {
                button: MouseButton::Left,
            },
        ] {
            let mut first = field(click(0, 10, "a"), "Part number");
            first.action = action;
            let (steps, _) = normalize(
                vec![first, typed(2000, "Part number", "b")],
                NormalizeOptions::default(),
            );
            assert_eq!(steps.len(), 2);
        }
    }

    #[test]
    fn double_click_into_field_then_typing_stays_two_steps() {
        let (steps, _) = normalize(
            vec![
                field(click(0, 10, "a"), "Part number"),
                field(click(150, 10, "b"), "Part number"),
                typed(2000, "Part number", "c"),
            ],
            NormalizeOptions::default(),
        );
        assert_eq!(steps.len(), 2);
        assert!(matches!(steps[0].action, Action::DoubleClick { .. }));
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
