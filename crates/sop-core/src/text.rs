//! Deterministic, template-based step instructions.
//!
//! This is the no-AI baseline: UI Automation usually gives us the control
//! type and its label, which is enough for a precise sentence. An optional AI
//! pass can later rewrite these, but the tool must be useful without one.

use crate::model::{Action, ControlKind, MouseButton, Step};

/// A piece of instruction text; `strong` runs are rendered bold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub strong: bool,
}

impl Run {
    fn plain(t: impl Into<String>) -> Self {
        Self {
            text: t.into(),
            strong: false,
        }
    }
    fn strong(t: impl Into<String>) -> Self {
        Self {
            text: t.into(),
            strong: true,
        }
    }
}

/// Max characters of an element label or typed text to quote verbatim.
const MAX_LABEL: usize = 60;

fn clip(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= MAX_LABEL {
        s
    } else {
        let mut out: String = s.chars().take(MAX_LABEL - 1).collect();
        out.push('…');
        out
    }
}

fn verb(action: &Action) -> &'static str {
    match action {
        Action::Click {
            button: MouseButton::Right,
        } => "Right-click",
        Action::Click {
            button: MouseButton::Middle,
        } => "Middle-click",
        Action::DoubleClick { .. } => "Double-click",
        _ => "Click",
    }
}

/// Builds the one-line instruction for a step.
pub fn instruction(step: &Step) -> Vec<Run> {
    let label = step
        .element
        .as_ref()
        .map(|e| clip(&e.name))
        .filter(|n| !n.is_empty());
    let window = clip(&step.window.title);

    if let Action::EnterText { text } = &step.action {
        // The typed value is quoted verbatim: the reader must reproduce it
        // exactly, so it is never clipped or whitespace-normalized.
        let mut runs = if text.is_empty() {
            vec![Run::plain("Clear the ")]
        } else {
            vec![
                Run::plain("Type "),
                Run::strong(format!("\"{text}\"")),
                Run::plain(" into the "),
            ]
        };
        if let Some(l) = label {
            runs.push(Run::strong(l));
            runs.push(Run::plain(" field."));
        } else {
            runs.push(Run::plain("field."));
        }
        return runs;
    }

    let verb = verb(&step.action);
    let plain_click = matches!(
        step.action,
        Action::Click {
            button: MouseButton::Left
        }
    );
    let control = step.element.as_ref().and_then(|e| e.control.as_ref());

    let Some(label) = label else {
        // No accessible name: describe by location only.
        let mut runs = vec![Run::plain(format!("{verb} in the "))];
        if window.is_empty() {
            runs.push(Run::plain("highlighted area."));
        } else {
            runs.push(Run::strong(window));
            runs.push(Run::plain(" window at the highlighted location."));
        }
        return runs;
    };

    // Selection-style phrasing only reads naturally for a plain left click.
    let (lead, noun): (String, Option<&str>) = match control {
        Some(ControlKind::MenuItem) if plain_click => ("Select the ".into(), Some("menu item")),
        Some(ControlKind::TabItem) if plain_click => ("Open the ".into(), Some("tab")),
        Some(ControlKind::ListItem | ControlKind::TreeItem | ControlKind::DataItem)
            if plain_click =>
        {
            ("Select ".into(), None)
        }
        Some(ControlKind::RadioButton) if plain_click => ("Select the ".into(), Some("option")),
        Some(ControlKind::CheckBox) if plain_click => {
            ("Tick or untick the ".into(), Some("checkbox"))
        }
        Some(ControlKind::ComboBox) if plain_click => ("Open the ".into(), Some("drop-down")),
        Some(ControlKind::Edit | ControlKind::Document) => {
            (format!("{verb} in the "), Some("field"))
        }
        Some(ControlKind::Button | ControlKind::SplitButton) => {
            (format!("{verb} the "), Some("button"))
        }
        Some(ControlKind::Hyperlink) => (format!("{verb} the "), Some("link")),
        _ => (format!("{verb} "), None),
    };

    let mut runs = vec![Run::plain(lead), Run::strong(label)];
    match noun {
        Some(n) => runs.push(Run::plain(format!(" {n}."))),
        None => runs.push(Run::plain(".")),
    }
    runs
}

/// Plain-text rendering, with `strong` runs wrapped in `**` (Markdown).
pub fn instruction_markdown(step: &Step) -> String {
    instruction(step)
        .into_iter()
        .map(|r| {
            if r.strong {
                format!("**{}**", escape_md(&r.text))
            } else {
                r.text
            }
        })
        .collect()
}

/// Escapes Markdown inline syntax, including `|` so text is safe in tables.
pub fn escape_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(
            c,
            '*' | '_' | '`' | '[' | ']' | '\\' | '|' | '<' | '>' | '#'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Whether two consecutive steps happen in different windows, i.e. the
/// document should mention the window switch.
pub fn window_changed(prev: Option<&Step>, step: &Step) -> bool {
    match prev {
        None => true,
        Some(p) => p.window.title != step.window.title || p.window.process != step.window.process,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ElementInfo, Point, WindowInfo};

    fn step(action: Action, name: &str, control: Option<ControlKind>) -> Step {
        Step {
            at_ms: 0,
            action,
            point: Some(Point::default()),
            element: Some(ElementInfo {
                name: name.into(),
                control,
                ..Default::default()
            }),
            window: WindowInfo {
                title: "Orders".into(),
                ..Default::default()
            },
            screenshot: None,
        }
    }

    const LEFT: Action = Action::Click {
        button: MouseButton::Left,
    };

    #[test]
    fn button_click() {
        let s = step(LEFT, "Save", Some(ControlKind::Button));
        assert_eq!(instruction_markdown(&s), "Click the **Save** button.");
    }

    #[test]
    fn right_click_menu_item_does_not_say_select() {
        let s = step(
            Action::Click {
                button: MouseButton::Right,
            },
            "Copy",
            Some(ControlKind::MenuItem),
        );
        assert_eq!(instruction_markdown(&s), "Right-click **Copy**.");
    }

    #[test]
    fn double_click_list_item() {
        let s = step(
            Action::DoubleClick {
                button: MouseButton::Left,
            },
            "Report.xlsx",
            Some(ControlKind::ListItem),
        );
        assert_eq!(instruction_markdown(&s), "Double-click **Report.xlsx**.");
    }

    #[test]
    fn menu_item_and_tab() {
        assert_eq!(
            instruction_markdown(&step(LEFT, "File", Some(ControlKind::MenuItem))),
            "Select the **File** menu item."
        );
        assert_eq!(
            instruction_markdown(&step(LEFT, "Details", Some(ControlKind::TabItem))),
            "Open the **Details** tab."
        );
    }

    #[test]
    fn enter_text() {
        let s = step(
            Action::EnterText {
                text: "PN-1234".into(),
            },
            "Part number",
            Some(ControlKind::Edit),
        );
        assert_eq!(
            instruction_markdown(&s),
            "Type **\"PN-1234\"** into the **Part number** field."
        );
    }

    #[test]
    fn typed_text_is_verbatim() {
        let value = format!("REF  {}", "x".repeat(100));
        let s = step(
            Action::EnterText {
                text: value.clone(),
            },
            "Ref",
            Some(ControlKind::Edit),
        );
        assert_eq!(instruction(&s)[1].text, format!("\"{value}\""));
    }

    #[test]
    fn cleared_field() {
        let s = step(
            Action::EnterText {
                text: String::new(),
            },
            "Comment",
            Some(ControlKind::Edit),
        );
        assert_eq!(instruction_markdown(&s), "Clear the **Comment** field.");
    }

    #[test]
    fn unnamed_element_uses_window() {
        let s = step(LEFT, "  ", None);
        assert_eq!(
            instruction_markdown(&s),
            "Click in the **Orders** window at the highlighted location."
        );
    }

    #[test]
    fn long_labels_are_clipped_and_whitespace_collapsed() {
        let long = "word ".repeat(40);
        let s = step(LEFT, &long, Some(ControlKind::Button));
        let label = &instruction(&s)[1].text;
        assert!(label.chars().count() <= MAX_LABEL);
        assert!(label.ends_with('…'));
        assert!(!label.contains("  "));
    }

    #[test]
    fn markdown_is_escaped() {
        let s = step(LEFT, "a*b_c", Some(ControlKind::Button));
        assert_eq!(instruction_markdown(&s), "Click the **a\\*b\\_c** button.");
    }
}
