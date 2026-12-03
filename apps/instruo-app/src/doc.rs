//! The editor's document: the recording plus its edits, with undo and autosave.
//! The GUI holds no edit logic; every change goes through `Doc`. The
//! recording (`session.json`, screenshots) is never modified, and `edits.json`
//! is written only through `Edits::save`.

use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::Context;
use instruo_core::{
    Rect, Session,
    edits::{DocumentInfo, EDITS_FILE, Edits, StepEntry, StepSource},
    redact::{Exclusions, REDACTED, Redactor, redact_edited},
    text::instruction_markdown,
};

/// Most undo steps kept; the oldest is dropped beyond this.
const UNDO_LIMIT: usize = 200;

/// The read-only reason when `edits.json` was changed outside this `Doc`.
pub const CHANGED_ELSEWHERE: &str =
    "This recording was changed in another window. Reopen it to continue.";

/// One entry as the editor lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub entry: usize,
    /// Step number among shown entries (from 1); `None` when not shown.
    pub number: Option<usize>,
    pub deleted: bool,
}

/// Whether `a` and `b` differ at most in the drawn boxes of `entry`. A
/// preview rendered from `a` may then stand in for `b` while `b` renders:
/// the editor draws the current boxes on top, so it never shows less
/// masking than the export. Any other difference (terms, details, text,
/// deletions, other entries) means the old render must not be shown.
pub fn only_boxes_differ(a: &Edits, b: &Edits, entry: usize) -> bool {
    let (Some(_), Some(_)) = (a.steps.get(entry), b.steps.get(entry)) else {
        return false;
    };
    if a.steps.len() != b.steps.len() {
        return false;
    }
    let without_boxes = |e: &Edits| {
        let mut e = e.clone();
        e.steps[entry].redact_boxes.clear();
        e
    };
    without_boxes(a) == without_boxes(b)
}

/// The index in the edited session (`apply_edits`) of the step `entry`
/// becomes, or `None` when it is not shown (deleted, or an added step
/// without text) or out of range.
pub fn edited_index(edits: &Edits, entry: usize) -> Option<usize> {
    let steps = &edits.steps;
    steps
        .get(entry)
        .filter(|e| e.is_shown())
        .map(|_| steps[..entry].iter().filter(|e| e.is_shown()).count())
}

/// Each entry's sentence (Markdown) as the export writes it: the same
/// redactor and the same redaction of the edited recording as
/// `export_edited` uses. `None` for entries not shown. Pending text is not
/// included. Should redaction fail, shown entries read `[REDACTED]`: the
/// raw text is never returned in its place.
pub fn redacted_sentences(doc: &Doc) -> Vec<Option<String>> {
    let edits = &doc.edits;
    let redacted = Redactor::new(&[]).ok().and_then(|r| {
        let r = r.with_terms(&edits.redaction.always_black_out);
        redact_edited(&doc.raw, edits, &r, &Exclusions::default()).ok()
    });
    (0..edits.steps.len())
        .map(|entry| {
            let index = edited_index(edits, entry)?;
            Some(match &redacted {
                Some(r) => r
                    .session()
                    .steps
                    .get(index)
                    .map(instruction_markdown)
                    .unwrap_or_else(|| REDACTED.to_string()),
                None => REDACTED.to_string(),
            })
        })
        .collect()
}

/// Identifies an entry across changes that insert or remove entries: its
/// source, and how many earlier entries have the same source (several added
/// notes can share one).
pub type EntryKey = (StepSource, usize);

/// The key of `entry`, or `None` when out of range.
pub fn entry_key(edits: &Edits, entry: usize) -> Option<EntryKey> {
    let source = &edits.steps.get(entry)?.source;
    let occurrence = edits.steps[..entry]
        .iter()
        .filter(|e| e.source == *source)
        .count();
    Some((source.clone(), occurrence))
}

/// The entry with `key` (see [`entry_key`]), if it still exists.
pub fn find_entry(edits: &Edits, key: &EntryKey) -> Option<usize> {
    let (source, occurrence) = key;
    edits
        .steps
        .iter()
        .enumerate()
        .filter(|(_, e)| e.source == *source)
        .nth(*occurrence)
        .map(|(i, _)| i)
}

/// The editor's selected entry, never a deleted one. It stays on the same
/// step when undo, redo, a reset or an added step move it to another index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    entry: Option<usize>,
    /// The step `entry` shows (see [`entry_key`]).
    key: Option<EntryKey>,
    /// The doc version `entry` was last checked against.
    at: u64,
}

impl Selection {
    /// The first step that is not deleted, if any.
    pub fn first(doc: &Doc) -> Self {
        let mut selection = Selection {
            entry: None,
            key: None,
            at: 0,
        };
        let first = doc.rows().iter().find(|r| !r.deleted).map(|r| r.entry);
        selection.set(doc, first);
        selection
    }

    pub fn entry(&self) -> Option<usize> {
        self.entry
    }

    /// Selects `entry` and remembers which step it is.
    pub fn set(&mut self, doc: &Doc, entry: Option<usize>) {
        self.entry = entry;
        self.key = entry.and_then(|e| entry_key(&doc.edits, e));
        self.at = doc.version();
    }

    /// The user picked `entry`: text being typed for another entry is
    /// committed first. Also when `entry` is the selected index, since a
    /// change may have put another step there (a step added just above).
    pub fn select(&mut self, doc: &mut Doc, entry: usize) {
        if self.entry != Some(entry) {
            doc.commit_pending();
        }
        self.set(doc, Some(entry));
    }

    /// After a change to `doc` (`rows` is `doc.rows()`): back on the same
    /// step, wherever it now is. If that step is gone or deleted, the
    /// nearest one that is not.
    pub fn follow(&mut self, doc: &Doc, rows: &[Row]) {
        let selectable = |i: usize| rows.get(i).is_some_and(|r| !r.deleted);
        let mut entry = self.entry;
        if doc.version() != self.at {
            let found = self.key.as_ref().and_then(|k| find_entry(&doc.edits, k));
            entry = match (found, entry) {
                (Some(i), _) if selectable(i) => Some(i),
                (Some(i), _) => nearest_selectable(rows, i),
                (None, Some(old)) if selectable(old) => Some(old),
                (None, Some(old)) => nearest_selectable(rows, old),
                (None, None) => rows.iter().find(|r| !r.deleted).map(|r| r.entry),
            };
        }
        if let Some(e) = entry
            && !selectable(e)
        {
            entry = nearest_selectable(rows, e);
        }
        self.set(doc, entry);
    }
}

/// The first entry after `entry` that is not deleted, else the last one
/// before it.
pub fn nearest_selectable(rows: &[Row], entry: usize) -> Option<usize> {
    rows.iter()
        .skip(entry + 1)
        .find(|r| !r.deleted)
        .or_else(|| {
            rows.iter()
                .take(entry.min(rows.len()))
                .rev()
                .find(|r| !r.deleted)
        })
        .map(|r| r.entry)
}

/// Every box drawn on the screenshot `file`, as `(entry, index, rect)`:
/// the boxes of all entries showing that file, deleted ones included,
/// since the export blacks them out on every step showing it. Automatic
/// masks are not drawn boxes and are never listed.
pub fn drawn_boxes_for_file(edits: &Edits, raw: &Session, file: &str) -> Vec<(usize, usize, Rect)> {
    let shows_file = |e: &StepEntry| {
        let source = match e.source {
            StepSource::Recorded(i) => Some(i),
            StepSource::Added { screenshot_from } => screenshot_from,
        };
        source
            .and_then(|i| raw.steps.get(i))
            .and_then(|s| s.screenshot.as_ref())
            .is_some_and(|s| s.file == file)
    };
    edits
        .steps
        .iter()
        .enumerate()
        .filter(|(_, e)| shows_file(e))
        .flat_map(|(entry, e)| {
            e.redact_boxes
                .iter()
                .enumerate()
                .map(move |(index, rect)| (entry, index, *rect))
        })
        .collect()
}

/// Size and modification time of a file, to notice changes made elsewhere.
type FileStamp = (u64, Option<SystemTime>);

/// The stamp of `edits.json` in `session_dir`; `None` when it is absent or
/// not a regular file.
fn stamp(session_dir: &Path) -> Option<FileStamp> {
    fs::metadata(session_dir.join(EDITS_FILE))
        .ok()
        .filter(|m| m.is_file())
        .map(|m| (m.len(), m.modified().ok()))
}

pub struct Doc {
    pub session_dir: PathBuf,
    pub raw: Session,
    pub edits: Edits,
    /// Why editing is disabled: `edits.json` couldn't be loaded or applied,
    /// or it was changed elsewhere ([`CHANGED_ELSEWHERE`]).
    pub read_only: Option<String>,
    pub save_error: Option<String>,
    undo: VecDeque<Edits>,
    redo: Vec<Edits>,
    pending: Option<(usize, String)>,
    /// When the pending text was last changed.
    last_typed: Option<Instant>,
    version: u64,
    /// `edits.json` as this Doc last read or wrote it.
    on_disk: Option<FileStamp>,
}

impl Doc {
    pub fn open(session_dir: &Path) -> anyhow::Result<Doc> {
        let raw = Session::load(session_dir)
            .with_context(|| format!("can't open the recording in {}", session_dir.display()))?;
        // Before reading: a write in between then looks like a change made
        // elsewhere, which is the safe side.
        let on_disk = stamp(session_dir);
        let loaded = Edits::load(session_dir, &raw)
            .map_err(|e| e.to_string())
            .and_then(|e| e.validate(&raw).map(|()| e).map_err(|e| e.to_string()));
        let (edits, read_only) = match loaded {
            Ok(edits) => (edits, None),
            Err(reason) => (Edits::for_session(&raw), Some(reason)),
        };
        Ok(Doc {
            session_dir: session_dir.to_path_buf(),
            raw,
            edits,
            read_only,
            save_error: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            pending: None,
            last_typed: None,
            version: 0,
            on_disk,
        })
    }

    /// Increments on every in-memory change.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut next = 1;
        self.edits
            .steps
            .iter()
            .enumerate()
            .map(|(entry, e)| {
                let number = e.is_shown().then(|| {
                    next += 1;
                    next - 1
                });
                Row {
                    entry,
                    number,
                    deleted: e.deleted,
                }
            })
            .collect()
    }

    /// The procedure title: the edited one if set, else the recorded one.
    pub fn title(&self) -> &str {
        self.edits
            .document
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(&self.raw.title)
    }

    /// The sentence (Markdown) to show for `entry`: its text as typed if it
    /// has one, else the generated sentence; empty for an added step
    /// without text. `None` when `entry` is out of range.
    pub fn sentence(&self, entry: usize) -> Option<String> {
        let e = self.edits.steps.get(entry)?;
        if let Some(text) = &e.text {
            return Some(text.clone());
        }
        Some(match e.source {
            StepSource::Recorded(i) => self
                .raw
                .steps
                .get(i)
                .map(instruo_core::text::instruction_markdown)
                .unwrap_or_default(),
            StepSource::Added { .. } => String::new(),
        })
    }

    /// Whether `entry` is a recorded step whose generated sentence was
    /// replaced (an added step's text is its sentence, not a replacement).
    pub fn has_text_override(&self, entry: usize) -> bool {
        self.edits
            .steps
            .get(entry)
            .is_some_and(|e| matches!(e.source, StepSource::Recorded(_)) && e.text.is_some())
    }

    /// Whether "Reset text" applies to `entry`: a recorded step whose
    /// sentence was replaced, or is being typed over right now.
    pub fn can_reset_text(&self, entry: usize) -> bool {
        let typing = self.pending.as_ref().is_some_and(|(p, _)| *p == entry)
            && self
                .edits
                .steps
                .get(entry)
                .is_some_and(|e| matches!(e.source, StepSource::Recorded(_)));
        self.read_only.is_none() && (typing || self.has_text_override(entry))
    }

    /// The recorded step whose screenshot `entry` shows, if any.
    pub fn screenshot_source(&self, entry: usize) -> Option<usize> {
        let source = match self.edits.steps.get(entry)?.source {
            StepSource::Recorded(i) => Some(i),
            StepSource::Added { screenshot_from } => screenshot_from,
        }?;
        self.raw.steps.get(source)?.screenshot.as_ref()?;
        Some(source)
    }

    pub fn can_undo(&self) -> bool {
        self.read_only.is_none() && (!self.undo.is_empty() || self.pending.is_some())
    }

    pub fn can_redo(&self) -> bool {
        self.read_only.is_none() && !self.redo.is_empty() && self.pending.is_none()
    }

    fn save(&mut self) {
        match self.edits.save(&self.session_dir) {
            Ok(()) => {
                self.save_error = None;
                self.on_disk = stamp(&self.session_dir);
            }
            Err(e) => self.save_error = Some(format!("Changes can't be saved: {e}")),
        }
    }

    /// Whether `edits.json` changed (or appeared) since this Doc last read
    /// or wrote it, e.g. in a second window on the same recording. Saving
    /// then would overwrite that change, so the Doc turns read-only.
    fn changed_elsewhere(&mut self) -> bool {
        if stamp(&self.session_dir) == self.on_disk {
            return false;
        }
        self.read_only = Some(CHANGED_ELSEWHERE.to_string());
        true
    }

    /// Runs one change as a single undo step, after committing pending text.
    /// `f` returns false to reject it (nothing changes then).
    fn change(&mut self, f: impl FnOnce(&mut Edits) -> bool) -> bool {
        if self.read_only.is_some() {
            return false;
        }
        self.commit_pending();
        self.change_now(f)
    }

    fn change_now(&mut self, f: impl FnOnce(&mut Edits) -> bool) -> bool {
        if self.read_only.is_some() {
            return false;
        }
        let before = self.edits.clone();
        if !f(&mut self.edits) || self.changed_elsewhere() {
            self.edits = before;
            return false;
        }
        if self.undo.len() == UNDO_LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
        self.redo.clear();
        self.version += 1;
        self.save();
        true
    }

    fn entry_mut(edits: &mut Edits, entry: usize) -> Option<&mut StepEntry> {
        edits.steps.get_mut(entry)
    }

    /// Sets or clears `entry`'s text. Setting the text it already has is a
    /// no-op (false, no undo step, nothing saved).
    pub fn set_text(&mut self, entry: usize, text: Option<String>) -> bool {
        self.change(|e| match Self::entry_mut(e, entry) {
            Some(s) if s.text != text => {
                s.text = text;
                true
            }
            _ => false,
        })
    }

    pub fn delete(&mut self, entry: usize) -> bool {
        self.change(|e| {
            Self::entry_mut(e, entry)
                .map(|s| s.deleted = true)
                .is_some()
        })
    }

    pub fn restore(&mut self, entry: usize) -> bool {
        self.change(|e| {
            Self::entry_mut(e, entry)
                .map(|s| s.deleted = false)
                .is_some()
        })
    }

    /// Inserts an added step right after `entry`; returns its index.
    pub fn add_after(
        &mut self,
        entry: usize,
        text: String,
        screenshot_from: Option<usize>,
    ) -> Option<usize> {
        let index = entry + 1;
        let ok = self.change(|e| {
            if entry >= e.steps.len() {
                return false;
            }
            e.steps.insert(
                index,
                StepEntry {
                    source: StepSource::Added { screenshot_from },
                    deleted: false,
                    text: Some(text),
                    redact_boxes: Vec::new(),
                },
            );
            true
        });
        ok.then_some(index)
    }

    pub fn add_box(&mut self, entry: usize, rect: Rect) -> bool {
        self.change(|e| {
            Self::entry_mut(e, entry)
                .map(|s| s.redact_boxes.push(rect))
                .is_some()
        })
    }

    pub fn remove_box(&mut self, entry: usize, index: usize) -> bool {
        self.change(|e| match Self::entry_mut(e, entry) {
            Some(s) if index < s.redact_boxes.len() => {
                s.redact_boxes.remove(index);
                true
            }
            _ => false,
        })
    }

    pub fn set_document(&mut self, info: DocumentInfo) -> bool {
        self.change(|e| {
            e.document = info;
            true
        })
    }

    pub fn set_terms(&mut self, terms: Vec<String>) -> bool {
        self.change(|e| {
            e.redaction.always_black_out = terms;
            true
        })
    }

    /// Sets the document details and the "always black out" terms as one
    /// undo step. Nothing changes (and false is returned) when both are
    /// already set.
    pub fn set_details(&mut self, info: DocumentInfo, terms: Vec<String>) -> bool {
        self.change(|e| {
            if e.document == info && e.redaction.always_black_out == terms {
                return false;
            }
            e.document = info;
            e.redaction.always_black_out = terms;
            true
        })
    }

    /// A copy without undo history, for reading on another thread. Pending
    /// text is not included: commit it first.
    pub fn snapshot(&self) -> Doc {
        Doc {
            session_dir: self.session_dir.clone(),
            raw: self.raw.clone(),
            edits: self.edits.clone(),
            read_only: self.read_only.clone(),
            save_error: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            pending: None,
            last_typed: None,
            version: self.version,
            on_disk: self.on_disk,
        }
    }

    /// Discards all edits. A no-op (false) when there are none.
    pub fn reset_to_recording(&mut self) -> bool {
        let fresh = Edits::for_session(&self.raw);
        self.change(|e| {
            if *e == fresh {
                return false;
            }
            *e = fresh;
            true
        })
    }

    /// Stores text being typed without saving or creating an undo step.
    pub fn set_pending_text(&mut self, entry: usize, text: String) {
        self.set_pending_text_at(entry, text, Instant::now());
    }

    /// [`Doc::set_pending_text`], typed at `now`.
    pub fn set_pending_text_at(&mut self, entry: usize, text: String, now: Instant) {
        if self.read_only.is_some() {
            return;
        }
        if self.pending.as_ref().is_some_and(|(p, _)| *p != entry) {
            self.commit_pending();
        }
        self.pending = Some((entry, text));
        self.last_typed = Some(now);
    }

    /// Turns pending text into one `set_text`. Text equal to what the entry
    /// already has changes nothing (false, no undo step).
    pub fn commit_pending(&mut self) -> bool {
        self.last_typed = None;
        let Some((entry, text)) = self.pending.take() else {
            return false;
        };
        self.change_now(|e| match Self::entry_mut(e, entry) {
            Some(s) if s.text.as_deref() != Some(text.as_str()) => {
                s.text = Some(text);
                true
            }
            _ => false,
        })
    }

    /// How long until pending text has been left alone for `idle`; `None`
    /// when no text is pending.
    pub fn pending_idle_remaining(&self, now: Instant, idle: Duration) -> Option<Duration> {
        self.pending.as_ref()?;
        let since = self
            .last_typed
            .map_or(idle, |t| now.saturating_duration_since(t));
        Some(idle.saturating_sub(since))
    }

    /// Commits pending text once nothing was typed for `idle`, so a typing
    /// burst becomes one undo step and is saved even if the app then
    /// crashes. True when text was committed.
    pub fn commit_pending_if_idle(&mut self, now: Instant, idle: Duration) -> bool {
        match self.pending_idle_remaining(now, idle) {
            Some(left) if left.is_zero() => self.commit_pending(),
            _ => false,
        }
    }

    /// Called on close.
    pub fn flush_pending(&mut self) {
        self.commit_pending();
    }

    pub fn undo(&mut self) -> bool {
        if self.read_only.is_some() {
            return false;
        }
        self.commit_pending();
        if self.undo.is_empty() || self.read_only.is_some() || self.changed_elsewhere() {
            return false;
        }
        let Some(prev) = self.undo.pop_back() else {
            return false;
        };
        let current = std::mem::replace(&mut self.edits, prev);
        self.redo.push(current);
        self.version += 1;
        self.save();
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.read_only.is_some() {
            return false;
        }
        self.commit_pending();
        if self.redo.is_empty() || self.read_only.is_some() || self.changed_elsewhere() {
            return false;
        }
        let Some(next) = self.redo.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.edits, next);
        self.undo.push_back(current);
        self.version += 1;
        self.save();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use instruo_core::{
        Action, MouseButton, Point, Session, Step, Timestamp, WindowInfo,
        edits::{EDITS_FILE, Edits, StepSource},
    };
    use std::{
        fs,
        path::PathBuf,
        time::{Duration, Instant},
    };

    fn temp_session(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("instruo-app-doc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        for i in 0..3 {
            s.steps.push(Step {
                at_ms: i * 100,
                action: Action::Click {
                    button: MouseButton::Left,
                },
                point: Some(Point { x: 1, y: 1 }),
                element: None,
                window: WindowInfo::default(),
                screenshot: None,
                text: None,
                manual_redactions: Vec::new(),
            });
        }
        s.save(&dir).unwrap();
        dir
    }

    fn numbers(doc: &Doc) -> Vec<Option<usize>> {
        doc.rows().iter().map(|r| r.number).collect()
    }

    #[test]
    fn edited_index_counts_shown_entries() {
        let dir = temp_session("edited");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(edited_index(&doc.edits, 0), Some(0));
        assert!(doc.delete(0));
        assert_eq!(doc.add_after(1, String::new(), None), Some(2));
        assert_eq!(doc.add_after(2, "Press **Tab**.".into(), None), Some(3));
        // Entries: deleted, recorded, blank added, added, recorded.
        let edits = &doc.edits;
        assert_eq!(edited_index(edits, 0), None);
        assert_eq!(edited_index(edits, 1), Some(0));
        assert_eq!(edited_index(edits, 2), None);
        assert_eq!(edited_index(edits, 3), Some(1));
        assert_eq!(edited_index(edits, 4), Some(2));
        assert_eq!(edited_index(edits, 5), None);
        let edited = instruo_core::edits::apply_edits(&doc.raw, edits).unwrap();
        assert_eq!(
            edited.steps.len() - 1,
            2,
            "the last shown entry is the last step"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rows_number_only_shown_steps() {
        let dir = temp_session("rows");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.delete(1));
        assert_eq!(numbers(&doc), vec![Some(1), None, Some(2)]);
        assert!(doc.rows()[1].deleted);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn blank_added_row_has_no_number() {
        let dir = temp_session("blank");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.add_after(0, String::new(), None), Some(1));
        assert_eq!(numbers(&doc), vec![Some(1), None, Some(2), Some(3)]);
        assert!(!doc.rows()[1].deleted);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn delete_then_restore_round_trips_file() {
        let dir = temp_session("restore");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.delete(1));
        assert!(doc.restore(1));
        let reference = temp_session("restore-ref");
        Edits::for_session(&doc.raw).save(&reference).unwrap();
        assert_eq!(
            fs::read(dir.join(EDITS_FILE)).unwrap(),
            fs::read(reference.join(EDITS_FILE)).unwrap()
        );
        fs::remove_dir_all(&reference).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_redo() {
        let dir = temp_session("undo");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.version(), 0);
        assert!(doc.set_text(0, Some("hi".into())));
        assert_eq!(doc.version(), 1);
        assert!(doc.undo());
        assert_eq!(doc.edits.steps[0].text, None);
        assert_eq!(doc.version(), 2);
        assert_eq!(Edits::load(&dir, &doc.raw).unwrap(), doc.edits);
        assert!(doc.redo());
        assert_eq!(doc.edits.steps[0].text.as_deref(), Some("hi"));
        assert_eq!(Edits::load(&dir, &doc.raw).unwrap(), doc.edits);
        assert!(!doc.redo());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_mutation_clears_redo() {
        let dir = temp_session("clearredo");
        let mut doc = Doc::open(&dir).unwrap();
        doc.set_text(0, Some("a".into()));
        doc.undo();
        doc.delete(2);
        assert!(!doc.redo());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_history_is_capped() {
        let dir = temp_session("cap");
        let mut doc = Doc::open(&dir).unwrap();
        for i in 0..205 {
            assert!(doc.set_text(0, Some(format!("t{i}"))));
        }
        for _ in 0..200 {
            assert!(doc.undo());
        }
        assert!(!doc.undo());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn flush_pending_saves_uncommitted_text() {
        let dir = temp_session("flush");
        let mut doc = Doc::open(&dir).unwrap();
        doc.set_pending_text(0, "Open **Suppliers**".into());
        doc.flush_pending();
        let loaded = Edits::load(&dir, &doc.raw).unwrap();
        assert_eq!(loaded.steps[0].text.as_deref(), Some("Open **Suppliers**"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn typing_is_one_undo_step() {
        let dir = temp_session("typing");
        let mut doc = Doc::open(&dir).unwrap();
        doc.set_pending_text(0, "O".into());
        doc.set_pending_text(0, "Op".into());
        doc.set_pending_text(0, "Ope".into());
        assert!(doc.commit_pending());
        assert!(!doc.commit_pending());
        assert_eq!(doc.edits.steps[0].text.as_deref(), Some("Ope"));
        assert!(doc.undo());
        assert_eq!(doc.edits.steps[0].text, None);
        assert!(!doc.undo());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_edits_open_read_only_and_file_untouched() {
        let dir = temp_session("corrupt");
        fs::write(dir.join(EDITS_FILE), "{").unwrap();
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.read_only.is_some());
        assert!(!doc.delete(0));
        doc.set_pending_text(0, "x".into());
        assert!(!doc.commit_pending());
        assert!(!doc.undo() && !doc.redo());
        assert_eq!(fs::read(dir.join(EDITS_FILE)).unwrap(), b"{");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_edits_open_read_only() {
        let dir = temp_session("invalid");
        let mut edits = Edits::for_session(&Session::load(&dir).unwrap());
        edits.steps.pop();
        edits.save(&dir).unwrap();
        let doc = Doc::open(&dir).unwrap();
        assert!(doc.read_only.is_some());
        assert_eq!(doc.edits.steps.len(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_session_is_an_error() {
        let dir = temp_session("nosession");
        fs::remove_file(dir.join("session.json")).unwrap();
        assert!(Doc::open(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_failure_keeps_edits_and_reports_error() {
        let dir = temp_session("savefail");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.read_only.is_none());
        // A directory in place of edits.json makes the rename fail.
        fs::create_dir(dir.join(EDITS_FILE)).unwrap();
        assert!(doc.delete(0));
        assert!(doc.edits.steps[0].deleted);
        assert!(
            doc.save_error
                .as_deref()
                .unwrap()
                .starts_with("Changes can't be saved: ")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn add_after_inserts_note() {
        let dir = temp_session("add");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.add_after(0, "Press **Tab**.".into(), Some(0)), Some(1));
        assert_eq!(
            doc.edits.steps[1].source,
            StepSource::Added {
                screenshot_from: Some(0)
            }
        );
        assert_eq!(numbers(&doc), vec![Some(1), Some(2), Some(3), Some(4)]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn out_of_range_is_a_no_op() {
        let dir = temp_session("range");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.delete(9));
        assert!(!doc.set_text(9, None));
        assert!(!doc.remove_box(0, 0));
        assert_eq!(doc.add_after(9, "x".into(), None), None);
        assert_eq!(doc.version(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn title_prefers_the_edited_one() {
        let dir = temp_session("title");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.title(), "t");
        let info = DocumentInfo {
            title: Some("Add a supplier".into()),
            ..DocumentInfo::default()
        };
        assert!(doc.set_document(info));
        assert_eq!(doc.title(), "Add a supplier");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sentence_is_override_or_generated() {
        let dir = temp_session("sentence");
        let mut doc = Doc::open(&dir).unwrap();
        let generated = instruo_core::text::instruction_markdown(&doc.raw.steps[0]);
        assert_eq!(doc.sentence(0), Some(generated));
        assert!(!doc.has_text_override(0));
        assert!(doc.set_text(0, Some("Open **Suppliers**".into())));
        assert_eq!(doc.sentence(0).as_deref(), Some("Open **Suppliers**"));
        assert!(doc.has_text_override(0));
        assert_eq!(doc.add_after(0, String::new(), None), Some(1));
        assert_eq!(doc.sentence(1).as_deref(), Some(""));
        assert!(doc.set_text(1, Some("Press **Tab**.".into())));
        assert!(
            !doc.has_text_override(1),
            "an added step's text is no override"
        );
        assert_eq!(doc.sentence(9), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn screenshot_source_needs_a_screenshot() {
        let dir = temp_session("shotsource");
        let mut s = Session::load(&dir).unwrap();
        s.steps[1].screenshot = Some(instruo_core::Screenshot {
            file: "shots/0002.png".into(),
            origin: Point { x: 0, y: 0 },
            width: 4,
            height: 4,
        });
        s.save(&dir).unwrap();
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.screenshot_source(0), None);
        assert_eq!(doc.screenshot_source(1), Some(1));
        assert_eq!(doc.add_after(1, "x".into(), Some(1)), Some(2));
        assert_eq!(doc.screenshot_source(2), Some(1));
        assert_eq!(doc.add_after(0, "y".into(), None), Some(1));
        assert_eq!(doc.screenshot_source(1), None);
        assert_eq!(doc.screenshot_source(9), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn details_save_is_one_undo_step() {
        let dir = temp_session("details");
        let mut doc = Doc::open(&dir).unwrap();
        let info = DocumentInfo {
            title: Some("Add a supplier".into()),
            author: "J. Doe".into(),
            purpose: "Explain it.".into(),
            ..DocumentInfo::default()
        };
        assert!(doc.set_details(info.clone(), vec!["Northwind".into()]));
        assert_eq!(doc.edits.document, info);
        assert_eq!(doc.edits.redaction.always_black_out, ["Northwind"]);
        assert_eq!(Edits::load(&dir, &doc.raw).unwrap(), doc.edits);
        assert!(doc.undo());
        assert_eq!(doc.edits.document, DocumentInfo::default());
        assert!(doc.edits.redaction.always_black_out.is_empty());
        assert!(!doc.undo(), "set_details was more than one undo step");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn details_unchanged_or_read_only_is_a_no_op() {
        let dir = temp_session("details-noop");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.set_details(DocumentInfo::default(), Vec::new()));
        assert!(!doc.can_undo());
        fs::write(dir.join(EDITS_FILE), "{").unwrap();
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.set_details(DocumentInfo::default(), vec!["x".into()]));
        assert_eq!(fs::read(dir.join(EDITS_FILE)).unwrap(), b"{");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_boxes_differ_allows_just_this_entrys_boxes() {
        let dir = temp_session("onlyboxes");
        let doc = Doc::open(&dir).unwrap();
        let base = doc.edits.clone();
        let rect = Rect {
            left: 1,
            top: 2,
            right: 3,
            bottom: 4,
        };
        assert!(only_boxes_differ(&base, &base, 1));
        let mut boxes = base.clone();
        boxes.steps[1].redact_boxes.push(rect);
        assert!(only_boxes_differ(&base, &boxes, 1));
        assert!(only_boxes_differ(&boxes, &base, 1));
        assert!(
            !only_boxes_differ(&base, &boxes, 0),
            "another entry's boxes"
        );

        let mut changed: Vec<Edits> = Vec::new();
        let mut e = base.clone();
        e.redaction.always_black_out.push("ASML".into());
        changed.push(e);
        let mut e = base.clone();
        e.document.title = Some("Other".into());
        changed.push(e);
        let mut e = base.clone();
        e.steps[1].text = Some("Click **OK**.".into());
        changed.push(e);
        let mut e = base.clone();
        e.steps[1].deleted = true;
        changed.push(e);
        let mut e = base.clone();
        e.steps[0].deleted = true;
        changed.push(e);
        let mut e = base.clone();
        e.steps.pop();
        changed.push(e);
        for (i, e) in changed.iter().enumerate() {
            assert!(!only_boxes_differ(&base, e, 1), "change {i}");
            let mut with_box = e.clone();
            if let Some(s) = with_box.steps.get_mut(1) {
                s.redact_boxes.push(rect);
            }
            assert!(!only_boxes_differ(&base, &with_box, 1), "change {i} + box");
        }
        assert!(!only_boxes_differ(&base, &base, 9), "out of range");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn snapshot_has_the_edits_but_no_history() {
        let dir = temp_session("snapshot");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.delete(0));
        let copy = doc.snapshot();
        assert_eq!(copy.edits, doc.edits);
        assert_eq!(copy.version(), doc.version());
        assert!(!copy.can_undo());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn redacted_sentences_are_what_the_export_writes() {
        let dir = temp_session("redacted");
        let mut s = Session::load(&dir).unwrap();
        s.steps[1].action = Action::EnterText {
            text: "jane.doe@example.com".into(),
        };
        s.save(&dir).unwrap();
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.set_details(DocumentInfo::default(), vec!["northwind".into()]));
        assert!(doc.set_text(0, Some("Open **Northwind** details.".into())));
        assert!(
            doc.add_after(2, "Ask **Northwind** at jane@example.com.".into(), None)
                .is_some()
        );
        assert_eq!(doc.add_after(3, String::new(), None), Some(4));
        assert!(doc.delete(2));

        let rows = redacted_sentences(&doc);
        assert_eq!(rows.len(), 5);
        // As the reader sees it (Markdown escapes removed).
        let visible = |md: &Option<String>| -> String {
            instruo_core::text::parse_markdown_bold(md.as_deref().unwrap())
                .into_iter()
                .map(|r| r.text)
                .collect()
        };
        let first = visible(&rows[0]);
        assert!(first.contains("[REDACTED]"), "{first}");
        assert!(!first.to_lowercase().contains("northwind"), "{first}");
        assert_ne!(rows[0], doc.sentence(0));
        let typed = visible(&rows[1]);
        assert!(doc.sentence(1).unwrap().contains("jane.doe@example.com"));
        assert!(typed.contains("[REDACTED]"), "{typed}");
        assert!(!typed.contains("jane.doe"), "{typed}");
        assert_eq!(rows[2], None, "deleted");
        let added = visible(&rows[3]);
        assert!(added.contains("[REDACTED]"), "{added}");
        assert!(
            !added.contains("Northwind") && !added.contains("jane@"),
            "{added}"
        );
        assert_eq!(rows[4], None, "added without text");

        // The export path with no flags gives the same sentences.
        let redactor = instruo_core::redact::Redactor::new(&[])
            .unwrap()
            .with_terms(&doc.edits.redaction.always_black_out);
        let redacted = instruo_core::redact::redact_edited(
            &doc.raw,
            &doc.edits,
            &redactor,
            &instruo_core::redact::Exclusions::default(),
        )
        .unwrap();
        let exported: Vec<String> = redacted
            .session()
            .steps
            .iter()
            .map(instruo_core::text::instruction_markdown)
            .collect();
        let shown: Vec<String> = rows.into_iter().flatten().collect();
        assert_eq!(shown, exported);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_change_from_another_window_makes_this_one_read_only() {
        let dir = temp_session("twowindows");
        // No edits.json yet: B must notice that A created it.
        let mut a = Doc::open(&dir).unwrap();
        let mut b = Doc::open(&dir).unwrap();
        assert!(a.delete(0));
        assert!(!b.delete(1));
        assert_eq!(b.read_only.as_deref(), Some(CHANGED_ELSEWHERE));
        assert!(!b.edits.steps[1].deleted, "B kept a change it did not save");
        assert!(!b.can_undo());
        let on_disk = Edits::load(&dir, &a.raw).unwrap();
        assert!(on_disk.steps[0].deleted && !on_disk.steps[1].deleted);

        // edits.json exists: B must notice that A replaced it, also when
        // typed text is committed and on undo.
        let mut a = Doc::open(&dir).unwrap();
        let mut b = Doc::open(&dir).unwrap();
        assert!(a.set_text(1, Some("Open **Suppliers**".into())));
        b.set_pending_text(2, "xy".into());
        b.flush_pending();
        assert_eq!(b.read_only.as_deref(), Some(CHANGED_ELSEWHERE));
        assert!(!b.undo());
        let on_disk = Edits::load(&dir, &a.raw).unwrap();
        assert_eq!(on_disk, a.edits);
        // A's own saves keep working.
        assert!(a.restore(0));
        assert!(a.read_only.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_after_another_window_changed_the_file_is_refused() {
        let dir = temp_session("twowindows-undo");
        let mut a = Doc::open(&dir).unwrap();
        assert!(a.delete(0));
        let mut b = Doc::open(&dir).unwrap();
        assert!(b.delete(1));
        assert!(!a.undo());
        assert_eq!(a.read_only.as_deref(), Some(CHANGED_ELSEWHERE));
        assert!(a.edits.steps[0].deleted, "A's state is unchanged");
        assert_eq!(Edits::load(&dir, &b.raw).unwrap(), b.edits);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reset_of_an_unedited_recording_is_a_no_op() {
        let dir = temp_session("reset-noop");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.reset_to_recording());
        assert!(!doc.can_undo());
        assert_eq!(doc.version(), 0);
        assert!(!dir.join(EDITS_FILE).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn setting_the_current_text_is_a_no_op() {
        let dir = temp_session("text-noop");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.set_text(0, None));
        assert!(!doc.can_undo());
        assert!(!dir.join(EDITS_FILE).exists());
        assert!(doc.set_text(1, Some("Open **Suppliers**".into())));
        let version = doc.version();
        assert!(!doc.set_text(1, Some("Open **Suppliers**".into())));
        assert_eq!(doc.version(), version);
        assert!(doc.undo());
        assert!(!doc.can_undo(), "the repeated set_text pushed an undo step");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pending_text_commits_after_idle() {
        let dir = temp_session("idle");
        let mut doc = Doc::open(&dir).unwrap();
        let idle = Duration::from_secs(1);
        let t0 = Instant::now();
        assert!(!doc.commit_pending_if_idle(t0, idle), "nothing pending");
        doc.set_pending_text_at(0, "Open **Suppliers**".into(), t0);
        assert!(!doc.commit_pending_if_idle(t0 + Duration::from_millis(500), idle));
        assert!(doc.edits.steps[0].text.is_none());
        assert!(!dir.join(EDITS_FILE).exists());
        assert_eq!(
            doc.pending_idle_remaining(t0 + Duration::from_millis(500), idle),
            Some(Duration::from_millis(500))
        );
        assert!(doc.commit_pending_if_idle(t0 + Duration::from_millis(1100), idle));
        assert_eq!(
            doc.edits.steps[0].text.as_deref(),
            Some("Open **Suppliers**")
        );
        let loaded = Edits::load(&dir, &doc.raw).unwrap();
        assert_eq!(loaded.steps[0].text.as_deref(), Some("Open **Suppliers**"));
        assert_eq!(doc.pending_idle_remaining(t0, idle), None);
        assert!(!doc.commit_pending_if_idle(t0 + Duration::from_secs(5), idle));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn typing_burst_is_one_undo_step() {
        let dir = temp_session("burst");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.set_text(0, Some("Before".into())));
        let idle = Duration::from_secs(1);
        let t0 = Instant::now();
        doc.set_pending_text_at(0, "B".into(), t0);
        doc.set_pending_text_at(0, "Be".into(), t0 + Duration::from_millis(400));
        doc.set_pending_text_at(0, "Bef".into(), t0 + Duration::from_millis(800));
        // Each key restarts the wait: 1.1 s after the first, not yet idle.
        assert!(!doc.commit_pending_if_idle(t0 + Duration::from_millis(1100), idle));
        assert!(doc.commit_pending_if_idle(t0 + Duration::from_millis(1800), idle));
        assert_eq!(doc.edits.steps[0].text.as_deref(), Some("Bef"));
        assert!(doc.undo());
        assert_eq!(doc.edits.steps[0].text.as_deref(), Some("Before"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn committing_unchanged_text_adds_no_undo_step() {
        let dir = temp_session("same-text");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.set_text(0, Some("Same".into())));
        let version = doc.version();
        doc.set_pending_text(0, "Same".into());
        assert!(!doc.commit_pending());
        assert_eq!(doc.version(), version);
        assert!(doc.undo());
        assert!(!doc.can_undo());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reset_text_is_possible_while_typing() {
        let dir = temp_session("reset-typing");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.can_reset_text(0));
        doc.set_pending_text(0, "Typed".into());
        assert!(doc.can_reset_text(0));
        assert!(!doc.can_reset_text(1));
        // One click: the typing is committed, then the text is reset.
        assert!(doc.set_text(0, None));
        assert_eq!(doc.edits.steps[0].text, None);
        assert!(!doc.can_reset_text(0));
        assert!(doc.undo());
        assert_eq!(doc.edits.steps[0].text.as_deref(), Some("Typed"));
        // An added step's text is not an override.
        assert_eq!(doc.add_after(0, String::new(), None), Some(1));
        doc.set_pending_text(1, "Note".into());
        assert!(!doc.can_reset_text(1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn selection_follows_step_after_undo() {
        let dir = temp_session("follow");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.add_after(0, "Note".into(), None), Some(1));
        // Select recorded step 2, now at entry 3.
        let key = entry_key(&doc.edits, 3).unwrap();
        assert_eq!(key, (StepSource::Recorded(2), 0));
        assert_eq!(find_entry(&doc.edits, &key), Some(3));
        assert!(doc.undo());
        assert_eq!(find_entry(&doc.edits, &key), Some(2));
        assert!(doc.redo());
        assert_eq!(find_entry(&doc.edits, &key), Some(3));
        // The added note no longer exists after undo.
        let note = entry_key(&doc.edits, 1).unwrap();
        assert!(doc.undo());
        assert_eq!(find_entry(&doc.edits, &note), None);
        assert_eq!(entry_key(&doc.edits, 9), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// "+ Add step here" on the step just above the selected one: the new
    /// step takes the selected index, and must be the one selected (and
    /// typed into), not the step pushed down by it.
    #[test]
    fn adding_a_step_above_the_selection_selects_the_new_step() {
        let dir = temp_session("add-above");
        let mut doc = Doc::open(&dir).unwrap();
        let mut selection = Selection::first(&doc);
        selection.select(&mut doc, 1);
        doc.set_pending_text(1, "Typed".into());
        let new = doc.add_after(0, String::new(), None).unwrap();
        assert_eq!(new, 1);
        selection.select(&mut doc, new);
        // The next frame.
        selection.follow(&doc, &doc.rows());
        assert_eq!(selection.entry(), Some(1));
        assert_eq!(
            entry_key(&doc.edits, 1).unwrap().0,
            StepSource::Added {
                screenshot_from: None
            }
        );
        // The typing went to the step it was typed for.
        assert_eq!(doc.edits.steps[2].text.as_deref(), Some("Typed"));
        // And it stays on the new step through later changes.
        assert!(doc.set_text(3, Some("Later".into())));
        selection.follow(&doc, &doc.rows());
        assert_eq!(selection.entry(), Some(1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn selection_moves_off_a_deleted_step() {
        let dir = temp_session("select-deleted");
        let mut doc = Doc::open(&dir).unwrap();
        let mut selection = Selection::first(&doc);
        assert_eq!(selection.entry(), Some(0));
        selection.select(&mut doc, 2);
        assert!(doc.delete(2));
        selection.follow(&doc, &doc.rows());
        assert_eq!(selection.entry(), Some(1));
        assert!(doc.undo());
        selection.follow(&doc, &doc.rows());
        assert_eq!(selection.entry(), Some(1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn find_entry_tells_apart_notes_with_the_same_source() {
        let dir = temp_session("dupes");
        let mut doc = Doc::open(&dir).unwrap();
        assert_eq!(doc.add_after(0, "First".into(), None), Some(1));
        assert_eq!(doc.add_after(2, "Second".into(), None), Some(3));
        let added = StepSource::Added {
            screenshot_from: None,
        };
        let second = entry_key(&doc.edits, 3).unwrap();
        assert_eq!(second, (added.clone(), 1));
        assert_eq!(find_entry(&doc.edits, &(added.clone(), 0)), Some(1));
        assert_eq!(find_entry(&doc.edits, &second), Some(3));
        assert_eq!(find_entry(&doc.edits, &(added, 2)), None);
        // Undoing the second note leaves only the first.
        assert!(doc.undo());
        assert_eq!(find_entry(&doc.edits, &second), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drawn_boxes_for_shared_file() {
        let dir = temp_session("shared-boxes");
        let mut s = Session::load(&dir).unwrap();
        let shot = |file: &str| instruo_core::Screenshot {
            file: file.into(),
            origin: Point { x: 0, y: 0 },
            width: 4,
            height: 4,
        };
        s.steps[1].screenshot = Some(shot("shots/0002.png"));
        s.steps[2].screenshot = Some(shot("shots/0003.png"));
        s.save(&dir).unwrap();
        let mut doc = Doc::open(&dir).unwrap();
        let r = |n: i32| Rect {
            left: n,
            top: n,
            right: n + 1,
            bottom: n + 1,
        };
        // Entries: 0 rec, 1 rec (0002), 2 note from 1 (0002), 3 note from 1
        // (0002, deleted), 4 rec (0003).
        assert_eq!(doc.add_after(1, "Note".into(), Some(1)), Some(2));
        assert_eq!(doc.add_after(2, "Gone".into(), Some(1)), Some(3));
        assert!(doc.add_box(2, r(10)));
        assert!(doc.add_box(3, r(20)));
        assert!(doc.add_box(3, r(30)));
        assert!(doc.delete(3));
        assert!(doc.add_box(4, r(40)));
        assert_eq!(
            drawn_boxes_for_file(&doc.edits, &doc.raw, "shots/0002.png"),
            vec![(2, 0, r(10)), (3, 0, r(20)), (3, 1, r(30))]
        );
        assert_eq!(
            drawn_boxes_for_file(&doc.edits, &doc.raw, "shots/0003.png"),
            vec![(4, 0, r(40))]
        );
        assert!(drawn_boxes_for_file(&doc.edits, &doc.raw, "shots/0009.png").is_empty());
        // Removing goes to the owner, deleted or not.
        assert!(doc.remove_box(3, 0));
        assert_eq!(
            drawn_boxes_for_file(&doc.edits, &doc.raw, "shots/0002.png"),
            vec![(2, 0, r(10)), (3, 0, r(30))]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn can_undo_and_redo_follow_history() {
        let dir = temp_session("canundo");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(!doc.can_undo() && !doc.can_redo());
        doc.set_pending_text(0, "x".into());
        assert!(doc.can_undo());
        assert!(doc.undo());
        assert!(doc.can_redo() && !doc.can_undo());
        doc.set_pending_text(0, "y".into());
        assert!(!doc.can_redo(), "typing ends the redo history");
        fs::remove_dir_all(&dir).unwrap();
    }
}
