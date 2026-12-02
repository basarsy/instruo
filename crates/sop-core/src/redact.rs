//! Export-time redaction of sensitive text.
//!
//! Redaction never modifies the recorded session on disk: [`redact`]
//! returns a redacted copy of the session plus, per step, the screen areas
//! that exporters must black out in that step's screenshot.
//!
//! Covered here (platform-independent):
//! - all text that reaches a document: typed values, element labels,
//!   window titles and the procedure title;
//! - the field a redacted value was typed into, in every screenshot of
//!   that window;
//! - whole screenshots of excluded windows.
//!
//! Other text that is only visible in the pixels needs OCR, which is
//! platform-specific and adds rectangles through [`StepMask::rects`].

use std::ops::Range;

use regex::Regex;

use crate::model::{Action, Rect, Session, WindowInfo};

/// What a redacted piece of text is replaced with.
pub const REDACTED: &str = "[REDACTED]";

/// A rule that finds sensitive substrings.
#[derive(Debug, Clone)]
struct Pattern {
    re: Regex,
    /// Extra check that rejects false positives (e.g. a checksum).
    validate: Option<fn(&str) -> bool>,
}

/// Finds and replaces sensitive text.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    patterns: Vec<Pattern>,
}

impl Redactor {
    /// Built-in patterns (email addresses, payment card numbers, IBANs) plus
    /// the user's own regular expressions.
    pub fn new(custom: &[String]) -> Result<Self, regex::Error> {
        let mut patterns = vec![
            Pattern {
                re: Regex::new(
                    r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}",
                )?,
                validate: None,
            },
            Pattern {
                // 13-19 digits, optionally grouped with spaces or dashes.
                re: Regex::new(r"\b\d(?:[ -]?\d){12,18}\b")?,
                validate: Some(luhn_ok),
            },
            Pattern {
                re: Regex::new(r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]){11,30}\b")?,
                validate: Some(iban_ok),
            },
        ];
        for c in custom {
            patterns.push(Pattern {
                re: Regex::new(c)?,
                validate: None,
            });
        }
        Ok(Self { patterns })
    }

    /// A redactor that finds nothing, for `--no-redact`.
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Byte ranges of all sensitive substrings, sorted and merged.
    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        let mut hits: Vec<Range<usize>> = self
            .patterns
            .iter()
            .flat_map(|p| {
                p.re.find_iter(text)
                    .filter(|m| !m.is_empty())
                    .filter(|m| p.validate.is_none_or(|v| v(m.as_str())))
                    .map(|m| m.range())
            })
            .collect();
        hits.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(hits.len());
        for r in hits {
            match merged.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => merged.push(r),
            }
        }
        merged
    }

    /// `text` with every sensitive substring replaced by [`REDACTED`].
    pub fn redact_text(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut pos = 0;
        for r in self.find(text) {
            out.push_str(&text[pos..r.start]);
            out.push_str(REDACTED);
            pos = r.end;
        }
        out.push_str(&text[pos..]);
        out
    }
}

/// Windows whose screenshots are blacked out entirely.
#[derive(Debug, Clone, Default)]
pub struct Exclusions {
    /// Case-insensitive substrings of the window title.
    pub titles: Vec<String>,
    /// Case-insensitive process names, e.g. `keepass.exe`.
    pub processes: Vec<String>,
}

impl Exclusions {
    pub fn matches(&self, w: &WindowInfo) -> bool {
        let title = w.title.to_lowercase();
        self.titles
            .iter()
            .any(|t| !t.is_empty() && title.contains(&t.to_lowercase()))
            || self
                .processes
                .iter()
                .any(|p| !p.is_empty() && w.process.eq_ignore_ascii_case(p))
    }
}

/// Screen areas to black out in one step's screenshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepMask {
    /// Black out the whole screenshot.
    pub blank: bool,
    /// Rectangles in screen coordinates.
    pub rects: Vec<Rect>,
}

/// A session prepared for export: redacted text plus one mask per step.
/// Only [`redact`] creates one, so exporters cannot skip redaction.
#[derive(Debug, Clone)]
pub struct Redacted {
    pub session: Session,
    masks: Vec<StepMask>,
}

impl Redacted {
    /// Mask for step `i`. `None` means the session was changed after
    /// redaction; exporters must then refuse to render the step.
    pub fn mask(&self, i: usize) -> Option<&StepMask> {
        (self.masks.len() == self.session.steps.len())
            .then(|| self.masks.get(i))
            .flatten()
    }

    /// Adds areas to black out in step `i` (e.g. found by OCR).
    pub fn add_rects(&mut self, i: usize, rects: impl IntoIterator<Item = Rect>) {
        if let Some(m) = self.masks.get_mut(i) {
            m.rects.extend(rects);
        }
    }
}

/// Applies `redactor` and `exclusions` to a copy of `session`.
pub fn redact(session: &Session, redactor: &Redactor, exclusions: &Exclusions) -> Redacted {
    let mut masks: Vec<StepMask> = session
        .steps
        .iter()
        .map(|s| StepMask {
            blank: exclusions.matches(&s.window),
            rects: Vec::new(),
        })
        .collect();

    // Fields that received a sensitive value keep showing it in later
    // screenshots of the same window (and the value was typed in earlier
    // ones too), so they are masked in every step of that window.
    let sensitive_fields: Vec<(&WindowInfo, Rect)> = session
        .steps
        .iter()
        .filter_map(|s| match &s.action {
            Action::EnterText { text } if !redactor.find(text).is_empty() => s
                .element
                .as_ref()
                .and_then(|e| e.bounds)
                .map(|b| (&s.window, b)),
            _ => None,
        })
        .collect();
    for (step, mask) in session.steps.iter().zip(&mut masks) {
        for (window, bounds) in &sensitive_fields {
            if same_window(&step.window, window) && !mask.rects.contains(bounds) {
                mask.rects.push(*bounds);
            }
        }
    }

    let mut out = session.clone();
    out.title = redactor.redact_text(&out.title);
    for step in &mut out.steps {
        step.window.title = redactor.redact_text(&step.window.title);
        if let Some(e) = &mut step.element {
            e.name = redactor.redact_text(&e.name);
        }
        if let Action::EnterText { text } = &mut step.action {
            *text = redactor.redact_text(text);
        }
    }
    Redacted {
        session: out,
        masks,
    }
}

fn same_window(a: &WindowInfo, b: &WindowInfo) -> bool {
    a.title == b.title && a.process == b.process
}

/// Luhn checksum over the digits of `s` (separators ignored).
fn luhn_ok(s: &str) -> bool {
    let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            if i % 2 == 1 {
                let d2 = d * 2;
                if d2 > 9 { d2 - 9 } else { d2 }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// ISO 13616 mod-97 check (spaces ignored).
fn iban_ok(s: &str) -> bool {
    let compact: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !(15..=34).contains(&compact.len()) {
        return false;
    }
    let rearranged = compact[4..].iter().chain(&compact[..4]);
    let mut rem: u32 = 0;
    for c in rearranged {
        let v = match c.to_digit(36) {
            Some(v) => v,
            None => return false,
        };
        rem = if v < 10 {
            (rem * 10 + v) % 97
        } else {
            (rem * 100 + v) % 97
        };
    }
    rem == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ElementInfo, MouseButton, Step, Timestamp};

    fn r() -> Redactor {
        Redactor::new(&[]).unwrap()
    }

    #[test]
    fn emails_are_redacted() {
        assert_eq!(
            r().redact_text("Inbox - jane.doe@example.co.uk - Mail"),
            "Inbox - [REDACTED] - Mail"
        );
    }

    #[test]
    fn card_numbers_need_a_valid_checksum() {
        assert_eq!(r().redact_text("4111 1111 1111 1111"), REDACTED);
        assert_eq!(
            r().redact_text("card 4111-1111-1111-1111."),
            "card [REDACTED]."
        );
        // Same length, bad checksum: an order number, not a card.
        assert_eq!(
            r().redact_text("4111 1111 1111 1112"),
            "4111 1111 1111 1112"
        );
        assert_eq!(r().redact_text("PN-1234"), "PN-1234");
    }

    #[test]
    fn ibans_need_a_valid_checksum() {
        assert_eq!(r().redact_text("DE89 3704 0044 0532 0130 00"), REDACTED);
        assert_eq!(r().redact_text("GB82WEST12345698765432"), REDACTED);
        assert_eq!(
            r().redact_text("DE00 3704 0044 0532 0130 00"),
            "DE00 3704 0044 0532 0130 00"
        );
    }

    #[test]
    fn custom_patterns_are_applied() {
        let r = Redactor::new(&[r"EMP-\d{5}".into()]).unwrap();
        assert_eq!(r.redact_text("for EMP-12345 only"), "for [REDACTED] only");
    }

    #[test]
    fn invalid_custom_pattern_is_an_error() {
        assert!(Redactor::new(&["(".into()]).is_err());
    }

    #[test]
    fn overlapping_matches_merge() {
        let r = Redactor::new(&[r"doe@".into()]).unwrap();
        assert_eq!(r.redact_text("x jane.doe@example.com y"), "x [REDACTED] y");
    }

    #[test]
    fn disabled_redactor_changes_nothing() {
        let t = "jane@example.com 4111 1111 1111 1111";
        assert_eq!(Redactor::disabled().redact_text(t), t);
    }

    #[test]
    fn exclusions_match_title_substring_and_process() {
        let ex = Exclusions {
            titles: vec!["keepass".into()],
            processes: vec!["Signal.exe".into()],
        };
        let w = |title: &str, process: &str| WindowInfo {
            title: title.into(),
            process: process.into(),
            bounds: None,
        };
        assert!(ex.matches(&w("Database.kdbx - KeePass", "x.exe")));
        assert!(ex.matches(&w("Chat", "signal.exe")));
        assert!(!ex.matches(&w("Orders", "erp.exe")));
    }

    fn session() -> Session {
        let window = WindowInfo {
            title: "Contact - jane@example.com".into(),
            process: "crm.exe".into(),
            bounds: None,
        };
        let field = Rect {
            left: 10,
            top: 10,
            right: 110,
            bottom: 30,
        };
        let mut s = Session::new("Update jane@example.com", Timestamp::UNIX_EPOCH);
        s.steps = vec![
            Step {
                at_ms: 0,
                action: Action::Click {
                    button: MouseButton::Left,
                },
                point: None,
                element: Some(ElementInfo {
                    name: "Email".into(),
                    bounds: Some(field),
                    ..Default::default()
                }),
                window: window.clone(),
                screenshot: None,
            },
            Step {
                at_ms: 1,
                action: Action::EnterText {
                    text: "new@example.com".into(),
                },
                point: None,
                element: Some(ElementInfo {
                    name: "Email".into(),
                    bounds: Some(field),
                    ..Default::default()
                }),
                window: window.clone(),
                screenshot: None,
            },
            Step {
                at_ms: 2,
                action: Action::Click {
                    button: MouseButton::Left,
                },
                point: None,
                element: Some(ElementInfo {
                    name: "OK".into(),
                    ..Default::default()
                }),
                window: WindowInfo {
                    title: "Other".into(),
                    process: "crm.exe".into(),
                    bounds: None,
                },
                screenshot: None,
            },
        ];
        s
    }

    #[test]
    fn redact_covers_all_exported_text() {
        let out = redact(&session(), &r(), &Exclusions::default());
        let s = &out.session;
        assert_eq!(s.title, "Update [REDACTED]");
        assert_eq!(s.steps[0].window.title, "Contact - [REDACTED]");
        assert_eq!(
            s.steps[1].action,
            Action::EnterText {
                text: REDACTED.into()
            }
        );
        let json = serde_json::to_string(s).unwrap();
        assert!(!json.contains("example.com"), "{json}");
    }

    #[test]
    fn sensitive_field_is_masked_in_its_window_only() {
        let out = redact(&session(), &r(), &Exclusions::default());
        let field = session().steps[0].element.as_ref().unwrap().bounds.unwrap();
        assert_eq!(out.masks[0].rects, vec![field]);
        assert_eq!(out.masks[1].rects, vec![field]);
        assert!(out.masks[2].rects.is_empty());
        assert!(out.masks.iter().all(|m| !m.blank));
    }

    #[test]
    fn excluded_window_is_blanked() {
        let ex = Exclusions {
            titles: vec!["other".into()],
            processes: vec![],
        };
        let out = redact(&session(), &r(), &ex);
        assert_eq!(
            out.masks.iter().map(|m| m.blank).collect::<Vec<_>>(),
            [false, false, true]
        );
    }

    #[test]
    fn original_session_is_untouched() {
        let s = session();
        let _ = redact(&s, &r(), &Exclusions::default());
        assert_eq!(s, session());
    }
}
