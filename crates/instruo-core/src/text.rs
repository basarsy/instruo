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
    if let Some(text) = step.text.as_deref().filter(|t| !t.trim().is_empty()) {
        return parse_markdown_bold(text);
    }
    if matches!(step.action, Action::Note) {
        return Vec::new();
    }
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
            let lead = match step.element.as_ref().and_then(|e| e.checked) {
                Some(true) => "Tick the ",
                Some(false) => "Untick the ",
                None => "Tick or untick the ",
            };
            (lead.into(), Some("checkbox"))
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

/// Inverse of [`instruction_markdown`]: `**…**` becomes a strong run and a
/// backslash before a character `escape_md` escapes yields that character
/// literally. Any other backslash (e.g. in a Windows path) and an unmatched `**`
/// stay literal text.
pub fn parse_markdown_bold(s: &str) -> Vec<Run> {
    fn push(runs: &mut Vec<Run>, text: String, strong: bool) {
        if text.is_empty() {
            return;
        }
        match runs.last_mut() {
            Some(last) if last.strong == strong => last.text.push_str(&text),
            _ => runs.push(Run { text, strong }),
        }
    }

    let chars: Vec<char> = s.chars().collect();
    let mut runs = Vec::new();
    let mut plain = String::new();
    // Text collected since an opening `**`, if one is pending.
    let mut open: Option<String> = None;
    let mut i = 0;
    while i < chars.len() {
        let cur = open.as_mut().unwrap_or(&mut plain);
        match chars[i] {
            '\\' if chars.get(i + 1).is_some_and(|c| ESCAPED.contains(c)) => {
                cur.push(chars[i + 1]);
                i += 2;
            }
            '*' if chars.get(i + 1) == Some(&'*') => {
                if let Some(strong) = open.take() {
                    push(&mut runs, std::mem::take(&mut plain), false);
                    push(&mut runs, strong, true);
                } else {
                    open = Some(String::new());
                }
                i += 2;
            }
            c => {
                cur.push(c);
                i += 1;
            }
        }
    }
    if let Some(rest) = open {
        plain.push_str("**");
        plain.push_str(&rest);
    }
    push(&mut runs, plain, false);
    runs
}

/// Markdown rendering of a step's instruction (see [`runs_to_markdown`]).
pub fn instruction_markdown(step: &Step) -> String {
    runs_to_markdown(&instruction(step))
}

/// Markdown for `runs`: every run's text escaped with [`escape_md`],
/// `strong` runs wrapped in `**`. [`parse_markdown_bold`] reads it back to
/// the same visible text.
pub fn runs_to_markdown(runs: &[Run]) -> String {
    runs.iter()
        .filter(|r| !r.text.is_empty())
        .map(|r| {
            if r.strong {
                format!("**{}**", escape_md(&r.text))
            } else {
                escape_md(&r.text)
            }
        })
        .collect()
}

/// Characters `escape_md` prefixes with a backslash.
const ESCAPED: [char; 10] = ['*', '_', '`', '[', ']', '\\', '|', '<', '>', '#'];

/// Escapes Markdown inline syntax, including `|` so text is safe in tables.
pub fn escape_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ESCAPED.contains(&c) {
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
            text: None,
            manual_redactions: Vec::new(),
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

    fn checkbox(checked: Option<bool>) -> Step {
        let mut s = step(LEFT, "Approved", Some(ControlKind::CheckBox));
        s.element.as_mut().unwrap().checked = checked;
        s
    }

    #[test]
    fn ticked_checkbox_says_tick() {
        assert_eq!(
            instruction_markdown(&checkbox(Some(true))),
            "Tick the **Approved** checkbox."
        );
    }

    #[test]
    fn unticked_checkbox_says_untick() {
        assert_eq!(
            instruction_markdown(&checkbox(Some(false))),
            "Untick the **Approved** checkbox."
        );
    }

    #[test]
    fn checkbox_with_unknown_state_says_tick_or_untick() {
        assert_eq!(
            instruction_markdown(&checkbox(None)),
            "Tick or untick the **Approved** checkbox."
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

    fn plain(t: &str) -> Run {
        Run::plain(t)
    }

    #[test]
    fn override_text_replaces_generated_sentence() {
        let mut s = step(LEFT, "Save", Some(ControlKind::Button));
        s.text = Some("Click **Save** to finish.".into());
        assert_eq!(
            instruction(&s),
            vec![plain("Click "), Run::strong("Save"), plain(" to finish.")]
        );
    }

    #[test]
    fn blank_override_falls_back_to_generated() {
        let mut s = step(LEFT, "Save", Some(ControlKind::Button));
        let generated = instruction(&s);
        s.text = Some("   ".into());
        assert_eq!(instruction(&s), generated);
    }

    #[test]
    fn markdown_round_trip() {
        let steps = [
            step(LEFT, "Save", Some(ControlKind::Button)),
            step(
                Action::Click {
                    button: MouseButton::Right,
                },
                "Copy",
                Some(ControlKind::MenuItem),
            ),
            step(
                Action::DoubleClick {
                    button: MouseButton::Left,
                },
                "Report.xlsx",
                Some(ControlKind::ListItem),
            ),
            step(
                Action::EnterText {
                    text: "PN-1234".into(),
                },
                "Part number",
                Some(ControlKind::Edit),
            ),
            step(
                Action::EnterText {
                    text: String::new(),
                },
                "Comment",
                Some(ControlKind::Edit),
            ),
            step(LEFT, "  ", None),
            step(LEFT, "a*b_c", Some(ControlKind::Button)),
        ];
        for s in &steps {
            assert_eq!(
                parse_markdown_bold(&instruction_markdown(s)),
                instruction(s)
            );
        }
    }

    #[test]
    fn markdown_round_trip_for_any_override_text() {
        for text in [
            r"\*\*x\*\*",
            "a ** b",
            r"Open C:\Data",
            r"x\_y [z] **b\*c**",
        ] {
            let mut s = step(LEFT, "Save", Some(ControlKind::Button));
            s.text = Some(text.into());
            assert_eq!(
                parse_markdown_bold(&instruction_markdown(&s)),
                instruction(&s),
                "{text}"
            );
        }
    }

    #[test]
    fn unmatched_bold_marker_is_literal() {
        assert_eq!(parse_markdown_bold("a ** b"), vec![plain("a ** b")]);
    }

    #[test]
    fn backslash_before_ordinary_char_is_literal() {
        assert_eq!(
            parse_markdown_bold(r"Open C:\Data"),
            vec![plain(r"Open C:\Data")]
        );
    }

    #[test]
    fn note_step_uses_its_text() {
        let mut s = step(Action::Note, "", None);
        s.text = Some("Press **Tab**.".into());
        assert_eq!(
            instruction(&s),
            vec![plain("Press "), Run::strong("Tab"), plain(".")]
        );
        s.text = None;
        assert!(instruction(&s).is_empty());
    }
}
