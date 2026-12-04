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
//!   that app;
//! - whole screenshots of excluded windows, and all of their text.
//!
//! Other text that is only visible in the pixels needs OCR, which is
//! platform-specific and adds rectangles through [`Redacted::add_rects`].
//!
//! When unsure, this module over-masks: a stray black box is cosmetic, a
//! missing one is a leak.

use std::{collections::HashMap, iter::once, ops::Range};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{
    edits::{Edits, EditsError, StepSource, apply_edits},
    model::{Action, Rect, Session, WindowInfo},
    text::{Run, parse_markdown_bold, runs_to_markdown},
};

/// What a redacted piece of text is replaced with.
pub const REDACTED: &str = "[REDACTED]";

/// A rule that finds sensitive substrings.
#[derive(Debug, Clone)]
struct Pattern {
    re: Regex,
    validate: Option<Validator>,
}

/// Extra check that rejects false positives (e.g. a checksum).
#[derive(Debug, Clone)]
struct Validator {
    check: fn(&str) -> bool,
    /// The pattern anchored to the whole input, for retrying shorter
    /// candidates.
    full: Regex,
}

impl Pattern {
    fn plain(re: &str) -> Result<Self, regex::Error> {
        Ok(Self {
            re: Regex::new(re)?,
            validate: None,
        })
    }

    fn validated(re: &str, check: fn(&str) -> bool) -> Result<Self, regex::Error> {
        Ok(Self {
            re: Regex::new(re)?,
            validate: Some(Validator {
                check,
                full: Regex::new(&format!("^(?:{re})$"))?,
            }),
        })
    }

    /// `validate = false` skips checksums (see [`Redactor::sensitive_words`]).
    fn matches(&self, text: &str, validate: bool) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        for m in self.re.find_iter(text).filter(|m| !m.is_empty()) {
            match &self.validate {
                _ if !validate => out.push(m.range()),
                None => out.push(m.range()),
                Some(v) if (v.check)(m.as_str()) => out.push(m.range()),
                Some(v) => out.extend(
                    valid_parts(m.as_str(), v.check, &v.full)
                        .into_iter()
                        .map(|r| r.start + m.start()..r.end + m.start()),
                ),
            }
        }
        out
    }
}

/// The longest leftmost sub-ranges of a rejected match that start and end
/// at group separators and pass `check`. A greedy match can swallow
/// trailing text (`"DE89 … 00 EUR"`, `"4111 … 1111 12/25"`) that makes
/// the checksum fail although a valid value is inside.
fn valid_parts(s: &str, check: fn(&str) -> bool, full: &Regex) -> Vec<Range<usize>> {
    let is_sep = |c: char| c == ' ' || c == '-';
    let seps = || s.char_indices().filter(|&(_, c)| is_sep(c));
    let starts: Vec<usize> = once(0)
        .chain(seps().map(|(i, c)| i + c.len_utf8()))
        .collect();
    let ends: Vec<usize> = seps().map(|(i, _)| i).chain(once(s.len())).collect();
    let mut out = Vec::new();
    let mut from = 0;
    for &st in &starts {
        if st < from {
            continue;
        }
        if let Some(&en) = ends.iter().rev().find(|&&en| {
            en > st && en - st < s.len() && full.is_match(&s[st..en]) && check(&s[st..en])
        }) {
            out.push(st..en);
            from = en;
        }
    }
    out
}

/// Finds and replaces sensitive text.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    patterns: Vec<Pattern>,
}

impl Redactor {
    /// Built-in patterns (email addresses, payment card numbers, IBANs, VAT
    /// numbers) plus
    /// the user's own regular expressions.
    pub fn new(custom: &[String]) -> Result<Self, regex::Error> {
        let mut patterns = vec![
            Pattern::plain(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")?,
            // 13-19 digits, optionally grouped with spaces or dashes.
            Pattern::validated(r"\b\d(?:[ -]?\d){12,18}\b", luhn_ok)?,
            Pattern::validated(r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]){11,30}\b", iban_ok)?,
            Pattern::plain(&vat_pattern())?,
        ];
        for c in custom {
            patterns.push(Pattern::plain(c)?);
        }
        Ok(Self { patterns })
    }

    /// Adds one case-insensitive literal pattern per non-blank term, for
    /// text the user always wants blacked out.
    pub fn with_terms(mut self, terms: &[String]) -> Self {
        for term in terms.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            self.patterns.push(
                // Escaped literals and fixed classes always compile.
                Pattern::plain(&term_pattern(term)).expect("term pattern is a valid regex"),
            );
        }
        self
    }

    /// A redactor that finds nothing, for `--no-redact`.
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Byte ranges of all sensitive substrings, sorted and merged.
    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        self.find_with(text, true)
    }

    fn find_with(&self, text: &str, validate: bool) -> Vec<Range<usize>> {
        let mut hits: Vec<Range<usize>> = self
            .patterns
            .iter()
            .flat_map(|p| p.matches(text, validate))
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

    /// Bounds of the OCR words that are part of a sensitive match.
    ///
    /// Each line is searched twice: with its words joined by spaces (a card
    /// number OCR splits into four groups), and with nearly touching words
    /// joined directly (an email address OCR splits at a dot). Extra
    /// matches only over-mask.
    ///
    /// Checksums are not applied: OCR routinely misreads a digit, which
    /// would fail the check and leave a real card number legible. In a
    /// screenshot a masked order number is only cosmetic.
    pub fn sensitive_words(&self, lines: &[Vec<OcrWord>]) -> Vec<Rect> {
        let mut out = Vec::new();
        for line in lines {
            for join_touching in [false, true] {
                let mut text = String::new();
                let mut spans = Vec::with_capacity(line.len());
                for (i, w) in line.iter().enumerate() {
                    if i > 0 && !(join_touching && touching(&line[i - 1].bounds, &w.bounds)) {
                        text.push(' ');
                    }
                    let start = text.len();
                    text.push_str(&w.text);
                    spans.push(start..text.len());
                }
                let hits = self.find_with(&text, false);
                for (w, span) in line.iter().zip(&spans) {
                    if hits
                        .iter()
                        .any(|h| h.start < span.end && span.start < h.end)
                        && !out.contains(&w.bounds)
                    {
                        out.push(w.bounds);
                    }
                }
            }
        }
        out
    }
}

/// A case-insensitive regex matching `term` literally. `(?i)` uses simple
/// case folding, which misses the Turkish dotted and dotless i (`İSTANBUL`
/// vs `istanbul`) and the German sharp s (`STRASSE` vs `straße`), so those
/// letters get explicit alternatives.
fn term_pattern(term: &str) -> String {
    const SHARP_S: &str = "(?:ss|ß|ẞ)";
    let mut re = String::from("(?i)");
    let mut chars = term.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            'i' | 'I' | 'İ' | 'ı' => re.push_str("[iIİı]"),
            'ß' | 'ẞ' => re.push_str(SHARP_S),
            's' | 'S' if chars.peek().is_some_and(|n| matches!(n, 's' | 'S')) => {
                chars.next();
                re.push_str(SHARP_S);
            }
            c => re.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    re
}

/// Whether `b` starts closer after `a` than a normal word space (about a
/// quarter of the text height).
fn touching(a: &Rect, b: &Rect) -> bool {
    let height = a.height().max(b.height()).max(1);
    (b.left - a.right) * 4 < height
}

/// A word found by OCR. `bounds` uses whatever coordinates the caller
/// wants the resulting masks in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    pub bounds: Rect,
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

impl StepMask {
    fn merge(&mut self, other: &StepMask) {
        self.blank |= other.blank;
        for r in &other.rects {
            if !self.rects.contains(r) {
                self.rects.push(*r);
            }
        }
    }
}

/// A session prepared for export: redacted text plus one mask per step.
/// Only [`redact`] creates one and the session cannot be changed
/// afterwards, so exporters cannot skip redaction.
#[derive(Debug, Clone)]
pub struct Redacted {
    session: Session,
    masks: Vec<StepMask>,
}

impl Redacted {
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Mask for step `i`. Exporters must refuse to render a step without
    /// one.
    pub fn mask(&self, i: usize) -> Option<&StepMask> {
        self.masks.get(i)
    }

    /// Adds areas to black out in screenshot `file` (e.g. found by OCR), in
    /// every step that shows it.
    pub fn add_rects(&mut self, file: &str, rects: &[Rect]) {
        let extra = StepMask {
            blank: false,
            rects: rects.to_vec(),
        };
        for (step, mask) in self.session.steps.iter().zip(&mut self.masks) {
            if step.screenshot.as_ref().is_some_and(|s| s.file == file) {
                mask.merge(&extra);
            }
        }
    }
}

/// Screen areas to black out in each step of the raw recording, before steps
/// that share a screenshot are merged.
fn step_masks(raw: &Session, redactor: &Redactor, exclusions: &Exclusions) -> Vec<StepMask> {
    let mut masks: Vec<StepMask> = raw
        .steps
        .iter()
        .map(|s| StepMask {
            blank: exclusions.matches(&s.window),
            // Boxes a caller already put on the steps (e.g. an edited session).
            rects: s.manual_redactions.clone(),
        })
        .collect();

    // A field that received a sensitive value shows it in later screenshots
    // (and the value was typed in earlier ones too). Mask it in every step
    // of the same app, not just the same title: titles often change on edit
    // ("Contact *"). If the window moved, follow it.
    let sensitive_fields: Vec<(&WindowInfo, Rect)> = raw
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
    for (step, mask) in raw.steps.iter().zip(&mut masks) {
        for (window, bounds) in &sensitive_fields {
            if step.window.process == window.process {
                mask.merge(&StepMask {
                    blank: false,
                    rects: vec![follow_window(*bounds, window, &step.window)],
                });
            }
        }
    }

    masks
}

/// Masks keyed by screenshot file, computed from every raw step (deleted
/// ones included, so no edit can lift a mask). Steps can share a screenshot
/// (text entry uses the next click's), so every step that shows a file gets
/// everything masked in that file.
fn masks_by_file(raw: &Session, step_masks: &[StepMask]) -> HashMap<String, StepMask> {
    let mut by_file: HashMap<String, StepMask> = HashMap::new();
    for (step, mask) in raw.steps.iter().zip(step_masks) {
        if let Some(shot) = &step.screenshot {
            by_file.entry(shot.file.clone()).or_default().merge(mask);
        }
    }
    by_file
}

/// Applies `redactor` and `exclusions` to a copy of `session`.
///
/// Meant for the raw recording. To export with `edits.json` applied, use
/// [`redact_edited`] on the raw recording instead of passing an edited
/// session here: only then do masks from deleted steps still apply. Boxes
/// already on the steps (`manual_redactions`) are kept either way.
pub fn redact(session: &Session, redactor: &Redactor, exclusions: &Exclusions) -> Redacted {
    redact_edited(session, &Edits::for_session(session), redactor, exclusions)
        .expect("Edits::for_session always validates against its session")
}

/// Applies `edits` to `raw`, then redacts the result.
///
/// Masks come from the whole raw recording, deleted steps included, and are
/// keyed by screenshot file: deleting or rearranging steps never lifts a
/// mask from a screenshot that is still shown. Edited and added text goes
/// through the same redaction as recorded text.
pub fn redact_edited(
    raw: &Session,
    edits: &Edits,
    redactor: &Redactor,
    exclusions: &Exclusions,
) -> Result<Redacted, EditsError> {
    // Validates the indices in `edits`; nothing below indexes before this.
    let mut out = apply_edits(raw, edits)?;

    let raw_masks = step_masks(raw, redactor, exclusions);
    let mut by_file = masks_by_file(raw, &raw_masks);
    // Output steps are the shown entries, in order (as in `apply_edits`).
    let mut kept = edits.steps.iter().filter(|e| e.is_shown());
    // A box drawn on an image applies to every step showing that file, even
    // when the step it was drawn on is deleted.
    for entry in &edits.steps {
        let source = match entry.source {
            StepSource::Recorded(i) => Some(i),
            StepSource::Added { screenshot_from } => screenshot_from,
        };
        if let Some(shot) = source
            .and_then(|i| raw.steps.get(i))
            .and_then(|s| s.screenshot.as_ref())
        {
            by_file
                .entry(shot.file.clone())
                .or_default()
                .merge(&StepMask {
                    blank: false,
                    rects: entry.redact_boxes.clone(),
                });
        }
    }

    out.title = redactor.redact_text(&out.title);
    let mut masks = Vec::with_capacity(out.steps.len());
    for step in &mut out.steps {
        let excluded = exclusions.matches(&step.window);
        let entry = kept.next();
        // A step with a screenshot gets the mask of its file. Without one
        // (or if the file were unknown, which cannot happen: edited steps
        // only show raw screenshots) it keeps its own recorded mask, so
        // nothing is dropped; an added step has none.
        let mut mask = step
            .screenshot
            .as_ref()
            .and_then(|s| by_file.get(&s.file))
            .or_else(|| match entry.map(|e| &e.source) {
                Some(StepSource::Recorded(i)) => raw_masks.get(*i),
                _ => None,
            })
            .cloned()
            .unwrap_or_default();
        mask.blank |= excluded;
        masks.push(mask);

        let redact_text = |s: &str| {
            if excluded && !s.is_empty() {
                REDACTED.to_string()
            } else {
                redactor.redact_text(s)
            }
        };
        step.window.title = redact_text(&step.window.title);
        if let Some(e) = &mut step.element {
            e.name = redact_text(&e.name);
        }
        if let Action::EnterText { text } = &mut step.action {
            *text = redact_text(text);
        }
        if let Some(t) = &mut step.text {
            *t = if excluded && !t.is_empty() {
                REDACTED.to_string()
            } else {
                redact_markdown(redactor, t)
            };
        }
    }
    Ok(Redacted {
        session: out,
        masks,
    })
}

/// Redacts step text written in Markdown (`**bold**`, backslash escapes) as
/// the reader sees it: the markup is parsed first, so an escape or a bold
/// marker inside a sensitive value cannot hide it from the patterns. A
/// replaced span is bold when it starts in bold. Returns Markdown again.
fn redact_markdown(redactor: &Redactor, md: &str) -> String {
    let runs = parse_markdown_bold(md);
    let visible: String = runs.iter().map(|r| r.text.as_str()).collect();
    // Byte offset in `visible` where each run starts, and its weight.
    let mut starts = Vec::with_capacity(runs.len());
    let mut at = 0;
    for r in &runs {
        starts.push((at, r.strong));
        at += r.text.len();
    }
    let strong_at = |pos: usize| {
        starts
            .iter()
            .rev()
            .find(|&&(start, _)| start <= pos)
            .is_some_and(|&(_, strong)| strong)
    };

    let mut out: Vec<Run> = Vec::new();
    let mut push = |text: &str, strong: bool| {
        if text.is_empty() {
            return;
        }
        match out.last_mut() {
            Some(last) if last.strong == strong => last.text.push_str(text),
            _ => out.push(Run {
                text: text.to_string(),
                strong,
            }),
        }
    };
    // Copies `visible[from..to]`, keeping each run's weight.
    let copy = |from: usize, to: usize, push: &mut dyn FnMut(&str, bool)| {
        for (i, &(start, strong)) in starts.iter().enumerate() {
            let end = starts.get(i + 1).map_or(visible.len(), |&(s, _)| s);
            let (a, b) = (start.max(from), end.min(to));
            if a < b {
                push(&visible[a..b], strong);
            }
        }
    };
    let mut pos = 0;
    for hit in redactor.find(&visible) {
        copy(pos, hit.start, &mut push);
        push(REDACTED, strong_at(hit.start));
        pos = hit.end;
    }
    copy(pos, visible.len(), &mut push);
    runs_to_markdown(&out)
}

/// `field` (seen in window `from`) translated to where it is in window
/// `to`, when `to` is the same-sized window at another position.
fn follow_window(field: Rect, from: &WindowInfo, to: &WindowInfo) -> Rect {
    match (from.bounds, to.bounds) {
        (Some(a), Some(b)) if a.width() == b.width() && a.height() == b.height() => {
            let (dx, dy) = (b.left - a.left, b.top - a.top);
            Rect {
                left: field.left + dx,
                top: field.top + dy,
                right: field.right + dx,
                bottom: field.bottom + dy,
            }
        }
        _ => field,
    }
}

/// VAT identification numbers: the EU formats (as listed by the EU's VIES
/// service), plus the United Kingdom, Norway and Switzerland. Each country
/// has its exact length, so capitalised words ("DESCRIPTION") and other
/// numbers stay readable. The country code must be in capitals, as VAT
/// numbers are printed, so "Order No 123456789" or a "de" before a number
/// is left alone. Spaces or dots may group the digits, and one
/// space or dash may follow the country code. There is no checksum: the
/// rules differ per country, and a masked lookalike is harmless.
fn vat_pattern() -> String {
    // `n` digits, optionally grouped with spaces or dots.
    fn d(n: usize) -> String {
        format!(r"\d(?:[ .]?\d){{{}}}", n - 1)
    }
    fn d_range(min: usize, max: usize) -> String {
        format!(r"\d(?:[ .]?\d){{{},{}}}", min - 1, max - 1)
    }
    let s = "[ .]?";
    let countries = [
        ("AT", format!("U{s}{}", d(8))),
        ("BE", format!("[01]{s}{}", d(9))),
        ("BG", d_range(9, 10)),
        ("CY", format!("{}{s}[A-Z]", d(8))),
        ("CZ", d_range(8, 10)),
        ("DE", d(9)),
        ("DK", d(8)),
        ("EE", d(9)),
        ("EL", d(9)),
        ("ES", format!("[A-Z0-9]{s}{}{s}[A-Z0-9]", d(7))),
        ("FI", d(8)),
        ("FR", format!("[A-HJ-NP-Z0-9]{{2}}{s}{}", d(9))),
        ("HR", d(11)),
        ("HU", d(8)),
        (
            "IE",
            format!(r"(?:{}[A-W][A-I]?|\d[A-Z+*]\d{{5}}[A-W])", d(7)),
        ),
        ("IT", d(11)),
        ("LT", format!("(?:{}|{})", d(12), d(9))),
        ("LU", d(8)),
        ("LV", d(11)),
        ("MT", d(8)),
        ("NL", format!("{}{s}B{s}{}", d(9), d(2))),
        ("PL", d(10)),
        ("PT", d(9)),
        ("RO", d_range(2, 10)),
        ("SE", d(12)),
        ("SI", d(8)),
        ("SK", d(10)),
        ("XI", format!("(?:{}|{})", d(12), d(9))),
        ("GB", format!("(?:{}|{})", d(12), d(9))),
        // "MVA" is part of the format, and keeps "ORDER NO 123456789" readable.
        ("NO", format!("{}{s}MVA", d(9))),
        ("CH", format!("E[ -]?{}(?: ?(?:MWST|TVA|IVA))?", d(9))),
    ];
    let alts: Vec<String> = countries
        .iter()
        .map(|(cc, body)| format!("{cc}[ -]?{body}"))
        .collect();
    format!(r"\b(?:{})\b", alts.join("|"))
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
    use crate::edits::StepEntry;
    use crate::model::{ElementInfo, MouseButton, Point, Screenshot, Step, Timestamp};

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
                text: None,
                manual_redactions: Vec::new(),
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
                text: None,
                manual_redactions: Vec::new(),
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
                    process: "explorer.exe".into(),
                    bounds: None,
                },
                screenshot: None,
                text: None,
                manual_redactions: Vec::new(),
            },
        ];
        s
    }

    fn shot(file: &str) -> Option<Screenshot> {
        Some(Screenshot {
            file: file.into(),
            origin: Point::default(),
            width: 1,
            height: 1,
        })
    }

    /// Words on line `row`, each 90 px wide, 100 px apart, 20 px tall.
    fn words(row: i32, line: &[&str]) -> Vec<OcrWord> {
        line.iter()
            .enumerate()
            .map(|(i, t)| OcrWord {
                text: (*t).into(),
                bounds: Rect {
                    left: i as i32 * 100,
                    top: row * 30,
                    right: i as i32 * 100 + 90,
                    bottom: row * 30 + 20,
                },
            })
            .collect()
    }

    /// (row, column) of each masked word.
    fn cells(rects: &[Rect]) -> Vec<(i32, i32)> {
        let mut v: Vec<_> = rects.iter().map(|r| (r.top / 30, r.left / 100)).collect();
        v.sort();
        v
    }

    #[test]
    fn ocr_words_inside_a_match_are_masked() {
        let lines = vec![
            words(0, &["Customer:", "jane.doe@example.com", "(VIP)"]),
            words(1, &["Card", "4111", "1111", "1111", "1111", "exp", "12/25"]),
            words(2, &["Nothing", "to", "see", "4111"]),
        ];
        let rects = r().sensitive_words(&lines);
        assert_eq!(cells(&rects), [(0, 1), (1, 1), (1, 2), (1, 3), (1, 4)]);
    }

    #[test]
    fn vat_numbers_are_redacted() {
        for vat in [
            "DE811907980",
            "DE 811 907 980",
            "NL859234567B01",
            "NL 8592.34.567.B01",
            "ATU12345678",
            "FRK7399859412",
            "BE0123456789",
            "ESX1234567X",
            "IE1234567T",
            "IT12345678901",
            "PL1234567890",
            "GB123456789",
            "CHE-123.456.789",
            "CHE-123.456.789 MWST",
            "NO123456789MVA",
        ] {
            assert_eq!(
                r().redact_text(&format!("VAT {vat}.")),
                "VAT [REDACTED].",
                "{vat}"
            );
        }
    }

    #[test]
    fn text_that_only_looks_like_a_vat_number_stays() {
        for text in [
            "DESCRIPTION",
            "DE12345",
            "DE1234567890123",
            "Order 811907980",
            "IT 2024",
            "PN-1234",
            "Order No 123456789",
            "ORDER NO 123456789",
            "Bestellnummer de 811907980",
        ] {
            assert_eq!(r().redact_text(text), text);
        }
    }

    #[test]
    fn ocr_vat_number_is_masked() {
        let lines = vec![
            words(0, &["VAT", "number", "DE811907980"]),
            words(1, &["DESCRIPTION", "NETHERLANDS"]),
        ];
        assert_eq!(cells(&r().sensitive_words(&lines)), [(0, 2)]);
    }

    #[test]
    fn ocr_words_split_inside_an_email_are_masked() {
        let mut line = words(0, &["Mail", "jane.doe@example.", "com"]);
        // OCR split the address at a dot: the pieces nearly touch.
        line[2].bounds.left = line[1].bounds.right + 2;
        line[2].bounds.right = line[2].bounds.left + 30;
        let rects = r().sensitive_words(&[line]);
        assert_eq!(cells(&rects).len(), 2);
        assert!(rects.iter().all(|r| r.left >= 100), "label is not masked");
    }

    #[test]
    fn ocr_misread_card_number_is_still_masked() {
        // Last digit misread: the Luhn check fails, the pixels still leak.
        let line = words(0, &["Card", "4111", "1111", "1111", "1112"]);
        assert_eq!(
            cells(&r().sensitive_words(&[line])),
            [(0, 1), (0, 2), (0, 3), (0, 4)]
        );
        // The text path keeps the checksum, so order numbers stay readable.
        assert_eq!(
            r().redact_text("4111 1111 1111 1112"),
            "4111 1111 1111 1112"
        );
    }

    #[test]
    fn checksum_patterns_retry_shorter_candidates() {
        assert_eq!(
            r().redact_text("DE89 3704 0044 0532 0130 00 EUR"),
            "[REDACTED] EUR"
        );
        assert_eq!(
            r().redact_text("4111 1111 1111 1111 12/25"),
            "[REDACTED] 12/25"
        );
        assert_eq!(
            r().redact_text("ref 12 4111 1111 1111 1111"),
            "ref 12 [REDACTED]"
        );
    }

    #[test]
    fn shared_screenshot_is_masked_for_every_step_showing_it() {
        // Text entry and the next click share a screenshot; the click is in
        // another app (or the title changed), so only the file links them.
        let mut s = session();
        s.steps[1].screenshot = shot("shots/0002.png");
        s.steps[2].screenshot = shot("shots/0002.png");
        let out = redact(&s, &r(), &Exclusions::default());
        let field = s.steps[1].element.as_ref().unwrap().bounds.unwrap();
        assert_eq!(out.masks[2].rects, vec![field]);
    }

    #[test]
    fn mask_follows_a_moved_window() {
        let at = |left, top| {
            Some(Rect {
                left,
                top,
                right: left + 400,
                bottom: top + 300,
            })
        };
        let mut s = session();
        s.steps[0].window.bounds = at(50, 50);
        s.steps[1].window.bounds = at(0, 0);
        let out = redact(&s, &r(), &Exclusions::default());
        assert_eq!(
            out.masks[0].rects,
            vec![Rect {
                left: 60,
                top: 60,
                right: 160,
                bottom: 80
            }]
        );
    }

    #[test]
    fn excluded_window_text_is_redacted() {
        let ex = Exclusions {
            titles: vec![],
            processes: vec!["explorer.exe".into()],
        };
        let out = redact(&session(), &r(), &ex);
        let step = &out.session.steps[2];
        assert_eq!(step.window.title, REDACTED);
        assert_eq!(step.element.as_ref().unwrap().name, REDACTED);
        // Steps in other windows keep their labels.
        assert_eq!(out.session.steps[0].element.as_ref().unwrap().name, "Email");
    }

    #[test]
    fn add_rects_applies_to_every_step_showing_the_file() {
        let mut s = session();
        s.steps[0].screenshot = shot("a.png");
        s.steps[2].screenshot = shot("a.png");
        let mut out = redact(&s, &Redactor::disabled(), &Exclusions::default());
        let r = Rect {
            left: 1,
            top: 1,
            right: 2,
            bottom: 2,
        };
        out.add_rects("a.png", &[r]);
        assert_eq!(out.masks[0].rects, vec![r]);
        assert_eq!(out.masks[2].rects, vec![r]);
        assert!(out.masks[1].rects.is_empty());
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
    fn sensitive_field_is_masked_in_its_app_only() {
        let mut s = session();
        // Title changed after editing: still the same app, still masked.
        s.steps[0].window.title = "Contact *".into();
        let out = redact(&s, &r(), &Exclusions::default());
        let field = s.steps[0].element.as_ref().unwrap().bounds.unwrap();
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

    fn entry(source: StepSource) -> StepEntry {
        StepEntry {
            source,
            deleted: false,
            text: None,
            redact_boxes: Vec::new(),
        }
    }

    fn rect(n: i32) -> Rect {
        Rect {
            left: n,
            top: n,
            right: n + 5,
            bottom: n + 5,
        }
    }

    #[test]
    fn deleting_the_typing_step_keeps_the_field_masked() {
        let mut s = session();
        s.steps[2].window = s.steps[0].window.clone();
        for (i, f) in ["a.png", "b.png", "c.png"].iter().enumerate() {
            s.steps[i].screenshot = shot(f);
        }
        let mut edits = Edits::for_session(&s);
        edits.steps[1].deleted = true;
        let out = redact_edited(&s, &edits, &r(), &Exclusions::default()).unwrap();
        let field = s.steps[1].element.as_ref().unwrap().bounds.unwrap();
        assert_eq!(out.session.steps.len(), 2);
        assert_eq!(out.masks.len(), 2);
        assert_eq!(out.masks[0].rects, vec![field]);
        assert_eq!(out.masks[1].rects, vec![field]);
    }

    #[test]
    fn drawn_box_masks_every_step_showing_that_file() {
        let mut s = session();
        s.steps[1].screenshot = shot("shots/0002.png");
        s.steps[2].screenshot = shot("shots/0002.png");
        let mut edits = Edits::for_session(&s);
        edits.steps[2].redact_boxes = vec![rect(300)];
        let out = redact_edited(&s, &edits, &Redactor::disabled(), &Exclusions::default()).unwrap();
        assert!(out.masks[1].rects.contains(&rect(300)));
        assert!(out.masks[2].rects.contains(&rect(300)));
        assert!(out.masks[0].rects.is_empty());
    }

    #[test]
    fn box_on_a_deleted_step_still_masks_the_shared_file() {
        let mut s = session();
        s.steps[1].screenshot = shot("shots/0002.png");
        s.steps[2].screenshot = shot("shots/0002.png");
        let mut edits = Edits::for_session(&s);
        edits.steps[2].redact_boxes = vec![rect(300)];
        edits.steps[2].deleted = true;
        let out = redact_edited(&s, &edits, &Redactor::disabled(), &Exclusions::default()).unwrap();
        assert_eq!(out.masks.len(), 2);
        assert!(out.masks[1].rects.contains(&rect(300)));
    }

    #[test]
    fn override_text_is_redacted() {
        let s = session();
        let mut edits = Edits::for_session(&s);
        edits.steps[0].text = Some("Send it to jane@example.com".into());
        let out = redact_edited(&s, &edits, &r(), &Exclusions::default()).unwrap();
        // Step text is Markdown, so the brackets are escaped.
        assert_eq!(
            out.session.steps[0].text.as_deref(),
            Some(r"Send it to \[REDACTED\]")
        );
        assert_eq!(visible(&out, 0), "Send it to [REDACTED]");
    }

    /// The text a reader sees for step `i` of a redacted session.
    fn visible(out: &Redacted, i: usize) -> String {
        crate::text::instruction(&out.session.steps[i])
            .into_iter()
            .map(|r| r.text)
            .collect()
    }

    fn redact_override(text: &str, terms: &[&str]) -> Redacted {
        let s = session();
        let mut edits = Edits::for_session(&s);
        edits.steps[0].text = Some(text.into());
        let terms: Vec<String> = terms.iter().map(|t| t.to_string()).collect();
        let r = r().with_terms(&terms);
        redact_edited(&s, &edits, &r, &Exclusions::default()).unwrap()
    }

    #[test]
    fn escaped_term_in_override_text_is_redacted() {
        let out = redact_override(r"Open ACME\_X now", &["ACME_X"]);
        let seen = visible(&out, 0);
        assert!(!seen.contains("ACME_X"), "{seen}");
        assert_eq!(seen, "Open [REDACTED] now");
    }

    #[test]
    fn term_split_by_bold_markers_is_redacted() {
        let out = redact_override("Call **Northwind** Traders", &["Northwind Traders"]);
        let seen = visible(&out, 0);
        assert!(!seen.contains("Northwind"), "{seen}");
        assert!(seen.contains(REDACTED), "{seen}");
    }

    #[test]
    fn escaped_email_in_override_text_is_redacted_whole() {
        let out = redact_override(r"Mail john\_doe@example.com today", &[]);
        let seen = visible(&out, 0);
        assert!(!seen.contains("john_doe"), "{seen}");
        assert!(!seen.contains("doe@example.com"), "{seen}");
        assert_eq!(seen, "Mail [REDACTED] today");
    }

    #[test]
    fn match_across_a_bold_boundary_is_fully_replaced() {
        let out = redact_override("Mail jane.**doe@example**.com or **Bob**", &[]);
        let runs = crate::text::instruction(&out.session.steps[0]);
        let seen: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(seen, "Mail [REDACTED] or Bob");
        // Formatting outside the match is kept.
        assert!(runs.iter().any(|r| r.strong && r.text == "Bob"), "{runs:?}");
    }

    #[test]
    fn replaced_span_starting_in_bold_stays_bold() {
        let out = redact_override("Send to **jane@exa**mple.com", &[]);
        let runs = crate::text::instruction(&out.session.steps[0]);
        let run = |text: &str, strong| crate::text::Run {
            text: text.into(),
            strong,
        };
        assert_eq!(runs, vec![run("Send to ", false), run(REDACTED, true)]);
    }

    #[test]
    fn terms_match_turkish_and_german_case_forms() {
        let pairs = [
            ("istanbul", "İSTANBUL"),
            ("İSTANBUL", "istanbul"),
            ("Işık", "IŞIK"),
            ("IŞIK", "Işık"),
            ("straße", "STRASSE"),
            ("STRASSE", "straße"),
            ("Strasse", "STRAẞE"),
        ];
        for (term, text) in pairs {
            let r = Redactor::new(&[]).unwrap().with_terms(&[term.into()]);
            assert_eq!(
                r.redact_text(&format!("at {text} now")),
                "at [REDACTED] now",
                "term {term:?} in text {text:?}"
            );
        }
    }

    #[test]
    fn skipped_blank_note_does_not_shift_masks() {
        // No screenshots: each recorded step falls back to its own mask, so
        // the entry behind each output step must be the right one.
        let s = session();
        let mut edits = Edits::for_session(&s);
        edits.steps.insert(
            0,
            entry(StepSource::Added {
                screenshot_from: None,
            }),
        );
        let out = redact_edited(&s, &edits, &r(), &Exclusions::default()).unwrap();
        let field = s.steps[0].element.as_ref().unwrap().bounds.unwrap();
        assert_eq!(out.session.steps.len(), 3);
        assert_eq!(out.masks.len(), 3);
        assert_eq!(out.masks[0].rects, vec![field]);
        assert_eq!(out.masks[1].rects, vec![field]);
        assert!(out.masks[2].rects.is_empty());
    }

    #[test]
    fn redact_keeps_boxes_already_on_the_steps() {
        let mut s = session();
        s.steps[0].screenshot = shot("a.png");
        s.steps[0].manual_redactions = vec![rect(400)];
        let out = redact(&s, &Redactor::disabled(), &Exclusions::default());
        assert!(out.masks[0].rects.contains(&rect(400)), "{:?}", out.masks);
        // Without a screenshot the step's own mask is used; it keeps the box too.
        s.steps[0].screenshot = None;
        let out = redact(&s, &Redactor::disabled(), &Exclusions::default());
        assert!(out.masks[0].rects.contains(&rect(400)), "{:?}", out.masks);
    }

    #[test]
    fn always_black_out_terms_are_literal_and_case_insensitive() {
        let r = Redactor::new(&[]).unwrap().with_terms(&[
            "PN-1234 (rev.A)".into(),
            "asml".into(),
            "  ".into(),
        ]);
        assert_eq!(
            r.redact_text("ASML part pn-1234 (REV.A) ok"),
            "[REDACTED] part [REDACTED] ok"
        );
        assert_eq!(r.redact_text("PN-1234 revXA"), "PN-1234 revXA");
        assert_eq!(r.redact_text("nothing here"), "nothing here");
    }

    #[test]
    fn borrowed_screenshot_of_excluded_window_is_blank() {
        let mut s = session();
        s.steps[2].window.title = "KeePass".into();
        s.steps[2].screenshot = shot("shots/0003.png");
        let mut edits = Edits::for_session(&s);
        edits.steps.push(StepEntry {
            text: Some("Copy the password.".into()),
            ..entry(StepSource::Added {
                screenshot_from: Some(2),
            })
        });
        let ex = Exclusions {
            titles: vec!["KeePass".into()],
            ..Default::default()
        };
        let out = redact_edited(&s, &edits, &r(), &ex).unwrap();
        assert_eq!(out.session.steps.len(), 4);
        assert!(out.masks[3].blank);
    }

    #[test]
    fn added_step_without_screenshot_is_blank_when_its_window_is_excluded() {
        let mut s = session();
        s.steps[2].window.title = "KeePass".into();
        let mut edits = Edits::for_session(&s);
        edits.steps.push(entry(StepSource::Added {
            screenshot_from: None,
        }));
        edits.steps[3].text = Some("note".into());
        let ex = Exclusions {
            titles: vec!["KeePass".into()],
            ..Default::default()
        };
        let out = redact_edited(&s, &edits, &r(), &ex).unwrap();
        assert!(out.masks[3].blank);
        assert_eq!(out.session.steps[3].text.as_deref(), Some(REDACTED));
    }

    #[test]
    fn invalid_edits_are_an_error_not_a_panic() {
        let s = session();
        let mut edits = Edits::for_session(&s);
        edits.steps[0].source = StepSource::Recorded(99);
        assert!(redact_edited(&s, &edits, &r(), &Exclusions::default()).is_err());
    }

    #[test]
    fn redact_matches_redact_edited_without_edits() {
        let mut s = session();
        s.steps[1].screenshot = shot("shots/0002.png");
        s.steps[2].screenshot = shot("shots/0002.png");
        let ex = Exclusions::default();
        let a = redact(&s, &r(), &ex);
        let b = redact_edited(&s, &Edits::for_session(&s), &r(), &ex).unwrap();
        assert_eq!(a.session, b.session);
        assert_eq!(a.masks, b.masks);
    }
}
