# Edits Pipeline Implementation Plan (editor, part 1 of 3)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A session folder can carry an `edits.json` (edited text, deleted and added steps, extra redaction boxes, document details, "always black out" terms), and `instruo export` produces the edited document from it, with redaction that a deletion can never weaken.

**Architecture:** All new logic lives in the portable crates. `instruo-core` gets an `edits` module (format, load and save, `apply_edits`), a text override and a `Note` action on `Step`, and a redaction entry point that computes screenshot masks from the *raw* recording and redacts text on the *edited* one. `instruo-export` gets the document fields. The CLI only wires these together. Parts 2 (the egui editor) and 3 (recording from the app, packaging) build on these interfaces and get their own plans.

**Not in this plan (part 2):** the OCR result cache (`ocr.json`). The CLI keeps scanning on every export, as today. The cache only matters once the editor previews screenshots.

**Tech Stack:** Rust 2024, serde/serde_json (already deps of `instruo-core`), regex, docx-rs. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-03-step-editor-design.md`. Read the sections "Edits are a separate file", "One pipeline for preview and export" and "Safety and failure behaviour".

## Global Constraints

- `session.json` and screenshots are never modified. Only `edits.json` is written, atomically (write `edits.json.tmp`, then rename), like `Session::save`.
- A missing `edits.json` means "as recorded": every existing session exports exactly as today.
- An unreadable `edits.json`, or one with `format_version` newer than supported, is an error. It is never silently replaced.
- Edited and added text goes through the same pattern redaction as recorded text.
- Screenshot masks come from the raw recording, deleted steps included, keyed by screenshot file.
- `instruo-core` and `instruo-export` stay platform-independent (CI builds and tests them on Linux).
- No new crates; cargo-deny's HTTP/TLS ban is untouched.
- CI gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo deny check`.
- Commit messages are plain sentences in the repo's style (no `feat:` prefixes), authored by `basarsy <basarsoyturk03@gmail.com>`, with no AI attribution. `scripts/check-commits.sh origin/main HEAD` must pass.

## Review Focus

- **`edits.json` that doesn't match the recording** (a recorded index out of range, or the same index listed twice, e.g. edits copied from another session): this must be an error naming the problem, not a panic or a silently wrong document. Test in Task 3.
- **Clearing a step's text box** (a `text` that is empty or whitespace only): treat as no override, so the generated sentence is used, not a blank step. Test in Task 2.
- **"Always black out" terms with regex characters or different case** (`PN-1234 (rev.A)`, `ASML` vs `asml`): match literally and case-insensitively. Blank terms are ignored. Test in Task 4.
- **Every step deleted**: export fails with the existing "session has no steps" message instead of writing an empty document. Test in Task 6.
- **An added step that borrows the screenshot of an excluded window** (`--exclude-window`): the borrowed image is fully blacked out, exactly as for the original step. Test in Task 4.

---

### Task 1: The edits format

**Files:**
- Create: `crates/instruo-core/src/edits.rs`
- Modify: `crates/instruo-core/src/lib.rs` (add `pub mod edits;`)

**Interfaces:**
- Produces (in `instruo_core::edits`):
  - `pub const EDITS_FILE: &str = "edits.json";` and `pub const EDITS_FORMAT_VERSION: u32 = 1;`
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] pub struct Edits { pub format_version: u32, pub steps: Vec<StepEntry>, #[serde(default)] pub document: DocumentInfo, #[serde(default)] pub redaction: RedactionSettings }`
  - `pub struct StepEntry { #[serde(flatten)] pub source: StepSource, #[serde(default, skip_serializing_if = "is_false")] pub deleted: bool, #[serde(default, skip_serializing_if = "Option::is_none")] pub text: Option<String>, #[serde(default, skip_serializing_if = "Vec::is_empty")] pub redact_boxes: Vec<Rect> }`
  - `#[serde(rename_all = "snake_case")] pub enum StepSource { Recorded(usize), Added { screenshot_from: Option<usize> } }`. This serializes as `{"recorded":3}` or `{"added":{"screenshot_from":2}}`. An added step's sentence is its `text`.
  - `#[derive(Default, ...)] pub struct DocumentInfo { pub title: Option<String>, pub doc_number: String, pub revision: String, pub author: String, pub purpose: String, pub scope: String, pub prerequisites: String }`. Every field is `#[serde(default)]`; strings are skipped when empty.
  - `#[derive(Default, ...)] pub struct RedactionSettings { pub always_black_out: Vec<String> }`
  - All of these are in `impl Edits`:
  - `pub fn for_session(session: &Session) -> Edits`: one `Recorded(i)` entry per step, in order, with nothing changed.
  - `pub fn load(session_dir: &Path, session: &Session) -> io::Result<Edits>`: returns `for_session` if the file is missing. Errors if the file is unreadable or invalid JSON, or if `format_version > EDITS_FORMAT_VERSION` (message like `session.json`'s: `"edits format v2 is newer than supported v1"`).
  - `pub fn save(&self, session_dir: &Path) -> io::Result<()>`: atomic, pretty JSON.

- [ ] **Step 1: Write the failing tests** in `edits.rs` `#[cfg(test)] mod tests` (use a temp dir named `instruo-edits-<test>-<pid>`, and build a small `Session` with 3 click steps):
  - `missing_file_means_as_recorded`: `load` → `steps == [Recorded(0), Recorded(1), Recorded(2)]`, nothing deleted, `document == DocumentInfo::default()`.
  - `save_then_load_round_trips`: an `Edits` with a deleted entry, an override `text`, a `redact_boxes` rect, an `Added { screenshot_from: Some(1) }` entry with text, a title, and an `always_black_out` term. After save and load, the result is equal, and no `edits.json.tmp` is left behind.
  - `json_shape_is_stable`: `serde_json::to_value` of `StepEntry { source: Recorded(2), deleted: true, .. }` equals `json!({"recorded": 2, "deleted": true})`, and an added entry equals `json!({"added": {"screenshot_from": null}, "text": "Press Tab"})`.
  - `newer_version_is_refused`: a file with `"format_version": 2` → `Err` whose message contains `"newer than supported"`.
  - `corrupt_file_is_an_error`: file content `{` → `Err`.
- [ ] **Step 2: Run** `cargo test -p instruo-core edits`. Expected: fails to compile (module missing).
- [ ] **Step 3: Implement** the types and functions above in `crates/instruo-core/src/edits.rs`.
- [ ] **Step 4: Run** `cargo test -p instruo-core edits`. Expected: 5 passed.
- [ ] **Step 5: Commit** `Add the edits.json format for edited recordings`.

### Task 2: Text overrides and added steps on `Step`

**Files:**
- Modify: `crates/instruo-core/src/model.rs` (`Action`, `Step`)
- Modify: `crates/instruo-core/src/text.rs` (`instruction`)
- Modify: every `Step { .. }` literal the compiler flags (in `instruo-capture/src/win/mod.rs` and tests). Add `text: None, manual_redactions: Vec::new()`.

**Interfaces:**
- Produces:
  - `Action::Note`, a unit variant serialized as `{"kind":"note"}`: an added step with no click.
  - On `Step`: `#[serde(default, skip_serializing_if = "Option::is_none")] pub text: Option<String>` (overrides the generated sentence) and `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub manual_redactions: Vec<Rect>` (screen coordinates).
  - `pub fn parse_markdown_bold(s: &str) -> Vec<Run>` in `text.rs`: the inverse of `instruction_markdown`. `**…**` becomes a strong run, and a backslash escape produces the next character literally. Unmatched `**` is kept as literal text.
  - `instruction(step)`: if `step.text` is `Some` and not whitespace-only, return `parse_markdown_bold(text)`. `Action::Note` with no usable text returns an empty `Vec`.

- [ ] **Step 1: Write the failing tests** in `text.rs` tests:
  - `override_text_replaces_generated_sentence`: a Save-button click step with `text = Some("Click **Save** to finish.")` → `[plain "Click ", strong "Save", plain " to finish."]`.
  - `blank_override_falls_back_to_generated`: `text = Some("   ")` → equals `instruction` of the same step with `text = None`.
  - `markdown_round_trip`: for each existing template test step, `parse_markdown_bold(&instruction_markdown(&s)) == instruction(&s)`. This includes a label containing `*` and `_`, to prove the escapes round-trip.
  - `unmatched_bold_marker_is_literal`: `parse_markdown_bold("a ** b")` → `[plain "a ** b"]`.
  - `note_step_uses_its_text`: `Action::Note` with `text = Some("Press **Tab**.")` → `[plain "Press ", strong "Tab", plain "."]`.
  - In `model.rs` tests, `old_session_json_still_loads`: the existing sample session serialized *without* the new fields loads with `text == None` and an empty `manual_redactions`.
- [ ] **Step 2: Run** `cargo test -p instruo-core`. Expected: compile errors or failures for the new tests.
- [ ] **Step 3: Implement** the variant, the fields, `parse_markdown_bold`, and the override branch at the top of `instruction`. Then fix the `Step` literals the compiler reports across the workspace.
- [ ] **Step 4: Run** `cargo test --workspace --locked`. Expected: all pass, and the existing template tests are unchanged.
- [ ] **Step 5: Commit** `Let a step carry its own sentence; add note steps`.

### Task 3: `apply_edits`

**Files:**
- Modify: `crates/instruo-core/src/edits.rs`

**Interfaces:**
- Consumes: `Edits`, `StepEntry`, `StepSource` (Task 1); `Step.text`, `Step.manual_redactions`, `Action::Note` (Task 2).
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum EditsError { IndexOutOfRange { index: usize, steps: usize }, DuplicateIndex(usize) }`, implementing `Display` and `std::error::Error`. The messages name the index, e.g. `"edits.json refers to step 7, but the recording has 5 steps"`.
  - `pub fn validate(&self, session: &Session) -> Result<(), EditsError>`: checks every `Recorded(i)` and every `screenshot_from` index. `Recorded` indices must be unique; `screenshot_from` may repeat.
  - `pub fn apply_edits(session: &Session, edits: &Edits) -> Result<Session, EditsError>`:
    - Calls `validate` first.
    - Builds steps in entry order and skips deleted entries.
    - A recorded entry is a clone of `session.steps[i]`, with `text` (whitespace-only becomes `None`) and `manual_redactions = redact_boxes`.
    - An added entry becomes `Step { action: Action::Note, point: None, element: None, text, manual_redactions: redact_boxes, .. }`:
      - `screenshot` and `window` are cloned from `session.steps[screenshot_from]` when set;
      - otherwise `screenshot: None` and `window` from the nearest preceding step in the output, or `WindowInfo::default()`;
      - `at_ms` is that source step's `at_ms`, or 0.
    - `title` comes from `document.title` when it is `Some` and not blank.

- [ ] **Step 1: Write the failing tests** (5-step session, steps named "A".."E"):
  - `unchanged_edits_give_the_same_session`: `apply_edits(&s, &Edits::for_session(&s)) == Ok(s.clone())`.
  - `deleted_steps_are_left_out`: steps 1 and 3 deleted → output names `["A", "C", "E"]`.
  - `added_step_borrows_screenshot_and_window`: an added entry after `Recorded(1)` with `screenshot_from: Some(1)` and text `"Press **Tab**."` → output step 2 has `Action::Note`, step 1's screenshot file and window title, and that text.
  - `added_step_without_screenshot_takes_previous_window`: `screenshot_from: None` → `screenshot == None`, and the window equals the previous output step's.
  - `title_override_applies`: `document.title = Some("Onboard a supplier")` → the session title changes; `Some("  ")` leaves it unchanged.
  - `out_of_range_index_is_an_error`: `Recorded(7)` → `Err(IndexOutOfRange { index: 7, steps: 5 })`, and its `to_string()` contains `"step 7"`.
  - `duplicate_index_is_an_error`: `Recorded(2)` twice → `Err(DuplicateIndex(2))`.
- [ ] **Step 2: Run** `cargo test -p instruo-core apply`. Expected: fails (not defined).
- [ ] **Step 3: Implement** `EditsError`, `validate` and `apply_edits` in `edits.rs`.
- [ ] **Step 4: Run** `cargo test -p instruo-core`. Expected: all pass.
- [ ] **Step 5: Commit** `Apply edits to a recording`.

### Task 4: Redaction that deletions cannot weaken

**Files:**
- Modify: `crates/instruo-core/src/redact.rs`

**Interfaces:**
- Consumes: `apply_edits`, `Edits` (Tasks 1 and 3); `Step.text`, `Step.manual_redactions` (Task 2).
- Produces:
  - `impl Redactor { pub fn with_terms(self, terms: &[String]) -> Self }`: adds one case-insensitive literal pattern per non-blank term (`(?i)` + `regex::escape(term.trim())`). It is infallible, because escaped literals always compile.
  - `pub fn redact_edited(raw: &Session, edits: &Edits, redactor: &Redactor, exclusions: &Exclusions) -> Result<Redacted, EditsError>`:
    1. **Masks.** Run today's mask logic (exclusion blanks, sensitive-field rects with `follow_window`) over **all** raw steps, merged by screenshot file into `HashMap<String, StepMask>`. Then merge every edit entry's `redact_boxes` into the map under the file its step shows. For an added entry that is the `screenshot_from` step's file.
    2. **Edited session.** Call `apply_edits`. Each output step with a screenshot gets the mask of its file. A step without one gets an empty mask, blank if its window is excluded.
    3. **Text.** Same as today, on the edited session: title, window title, element name, `EnterText` text, plus `step.text`. Excluded windows → `REDACTED`.
  - `pub fn redact(...)` keeps its signature and becomes `redact_edited(session, &Edits::for_session(session), ..).expect(...)`, so existing callers and tests are unchanged. `for_session` always validates.

- [ ] **Step 1: Write the failing tests** in `redact.rs` tests. Reuse the existing fixture style: an email typed into a field, then later clicks in the same app, each step with its own screenshot file.
  - `deleting_the_typing_step_keeps_the_field_masked`: the `EnterText` step is marked `deleted` → the later steps' masks still contain the field rect, and the output has one step fewer.
  - `drawn_box_masks_every_step_showing_that_file`: two steps share `shots/0002.png`; a `redact_boxes` rect on one → both output masks contain it.
  - `override_text_is_redacted`: `text = Some("Send it to jane@example.com")` → the output step text is `"Send it to [REDACTED]"`.
  - `always_black_out_terms_are_literal_and_case_insensitive`: `Redactor::new(&[]).unwrap().with_terms(&["PN-1234 (rev.A)".into(), "asml".into(), "  ".into()])`:
    - `redact_text("ASML part pn-1234 (REV.A) ok")` → `"[REDACTED] part [REDACTED] ok"`;
    - `redact_text("PN-1234 revXA")` is unchanged, which proves `(` and `.` are matched literally;
    - `redact_text("nothing here")` is unchanged, which proves the blank term matches nothing.
  - `borrowed_screenshot_of_excluded_window_is_blank`: an added step with `screenshot_from` pointing at a step whose window matches `Exclusions { titles: vec!["KeePass".into()], .. }` → its mask has `blank == true`.
  - `redact_matches_redact_edited_without_edits`: for the existing fixture, `redact(..)` and `redact_edited(.., &Edits::for_session(..), ..)` give equal sessions and masks.
- [ ] **Step 2: Run** `cargo test -p instruo-core redact`. Expected: new tests fail.
- [ ] **Step 3: Implement** `with_terms`, factor the mask computation out of `redact` into a private `fn masks_by_file(raw: &Session, redactor: &Redactor, exclusions: &Exclusions) -> HashMap<String, StepMask>`, then implement `redact_edited` and re-point `redact`.
- [ ] **Step 4: Run** `cargo test --workspace --locked`. Expected: all pass, including `crates/instruo-export/tests/redaction.rs` unchanged.
- [ ] **Step 5: Commit** `Compute screenshot masks from the raw recording so edits cannot lift them`.

### Task 5: Document details in the exports

**Files:**
- Modify: `crates/instruo-export/src/docx.rs` (Purpose/Scope/Prerequisites loop at the `["Purpose", "Scope", "Prerequisites"]` line)
- Modify: `crates/instruo-export/src/markdown.rs`
- Modify: `crates/instruo-export/src/lib.rs` (`ExportOptions`, line ~80)
- Test: `crates/instruo-export/tests/redaction.rs` (or a new `tests/document.rs` that reuses the same fixture style)

**Interfaces:**
- Produces: `ExportOptions` gains `pub purpose: String, pub scope: String, pub prerequisites: String`, all empty by default.
  - **Word:** each section shows its text as a normal paragraph, or the existing `[To be completed]` placeholder when empty. Multi-line text becomes one paragraph per line.
  - **Markdown:** writes `## Purpose`, `## Scope` and `## Prerequisites` before `## Procedure`, only for non-empty fields (escaped with `escape_md`). With all three empty, the output is byte-for-byte as today.
  - The exporters do **not** redact these fields: Task 6 passes them through `Redactor::redact_text` before building `ExportOptions`. Note this in the field docs.

- [ ] **Step 1: Write the failing tests**:
  - `docx_shows_purpose_and_placeholder`: `purpose = "Register suppliers.\nOnly for EU vendors."`, scope empty → the document XML contains both purpose lines and still contains `[To be completed]` (for Scope and Prerequisites).
  - `markdown_sections_only_when_filled`: `scope = "Purchasing team"` → `procedure.md` contains `"## Scope\n\nPurchasing team"` and contains neither `"## Purpose"` nor `"## Prerequisites"`.
  - `markdown_unchanged_without_details`: with default `ExportOptions`, `procedure.md` contains `"| **Recorded on** | "` followed (after that table row) directly by `"\n\n## Procedure\n"`, and contains no `"## Purpose"`, `"## Scope"` or `"## Prerequisites"`.
- [ ] **Step 2: Run** `cargo test -p instruo-export`. Expected: new tests fail.
- [ ] **Step 3: Implement** the fields and both writers.
- [ ] **Step 4: Run** `cargo test --workspace --locked`. Expected: pass.
- [ ] **Step 5: Commit** `Write Purpose, Scope and Prerequisites when they are filled in`.

### Task 6: `instruo export` and `instruo show` use `edits.json`

**Files:**
- Modify: `apps/instruo-cli/src/main.rs` (`export`, `show`, `RedactArgs::apply`, the `Command::Export` args)
- Create: `apps/instruo-cli/tests/edits.rs`
- Modify: `README.md` (Commands table, plus a short "Edited recordings" paragraph under Redaction)

**Interfaces:**
- Consumes: `Edits::load`, `redact_edited`, `Redactor::with_terms`, `ExportOptions.purpose/scope/prerequisites`, `EDITS_FILE`.
- Produces (CLI behaviour):
  - `instruo export` loads `Edits::load(session_dir, &session)`. A load error or `EditsError` stops the export with context `"reading edits.json (pass --ignore-edits to export the recording as recorded)"`.
  - New flag `--ignore-edits` uses `Edits::for_session` instead.
  - The redactor is `Redactor::new(&redact_pattern)?.with_terms(&edits.redaction.always_black_out)`. With `--no-redact` the terms still don't apply, matching today's meaning of `--no-redact`.
  - `RedactArgs::apply` calls `redact_edited`. The OCR scan iterates the edited session's screenshot files, which is the same set the export renders.
  - Document fields: each CLI flag (`--doc-number`, `--revision`, `--author`) overrides the file's value when non-empty. `purpose`, `scope` and `prerequisites` come from the file. All six pass through `redactor.redact_text`.
  - An edited session with zero steps → the existing `bail!("session has no steps")`.
  - `instruo show` prints the edited steps (same flag `--ignore-edits`).

- [ ] **Step 1: Write the failing integration tests** in `apps/instruo-cli/tests/edits.rs`. Run the built binary via `std::process::Command::new(env!("CARGO_BIN_EXE_instruo"))` on a temp session (3 click steps with `screenshot: None`, so no OCR is needed; pass `--no-ocr` anyway):
  - `export_applies_edits`: `edits.json` deletes step 2, overrides step 1's text to `"Open the **Suppliers** page."`, sets `purpose` → `export --md <dir> --no-ocr` exits 0, and `procedure.md` contains `"Open the **Suppliers** page."`, contains the purpose, and doesn't contain step 2's label.
  - `ignore_edits_exports_as_recorded`: same files plus `--ignore-edits` → step 2's label is present and the override is absent.
  - `cli_flag_overrides_file_doc_number`: file `doc_number = "WI-1"`, flag `--doc-number WI-2` → `procedure.md` contains `"WI-2"` and not `"WI-1"`.
  - `all_steps_deleted_fails`: every entry deleted → exit code ≠ 0, and stderr contains `"session has no steps"`.
  - `bad_edits_file_fails_with_hint`: `edits.json` = `{` → exit code ≠ 0, stderr contains `"--ignore-edits"`, and `edits.json` is unchanged afterwards (byte-compare).
  - `edited_text_is_redacted`: override text `"Mail jane@example.com"` → `procedure.md` contains `"[REDACTED]"` and not `"jane@example.com"`.
- [ ] **Step 2: Run** `cargo test -p instruo-cli`. Expected: failures (edits ignored).
- [ ] **Step 3: Implement** the wiring in `main.rs`, and update the README: add `--ignore-edits` to the Commands table, plus a paragraph saying `edits.json` (written by the upcoming editor) is applied by `export` and `show`, and that the recording itself is never changed.
- [ ] **Step 4: Run** the full gates: `cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked`. Expected: all pass. Then `cargo deny check` → `advisories ok, bans ok, licenses ok, sources ok`.
- [ ] **Step 5: Commit** `Apply edits.json in export and show; add --ignore-edits`.

### Task 7: End-to-end check and PR

**Files:** none new.

- [ ] **Step 1:** Run the e2e script locally (it takes over the mouse for about 30 s): `powershell -ExecutionPolicy Bypass -File scripts/e2e.ps1 -Exe target/debug/instruo.exe`. Expected: `All e2e checks passed.` (no `edits.json` is written, so behaviour is unchanged).
- [ ] **Step 2:** Do a manual check on a real session from `scripts/demo.ps1 -Scenario web`:
  - write an `edits.json` that deletes the "Type … Contact email" step and adds a box over the VAT field;
  - run `instruo export <session> --md <dir>`;
  - open the images. The email field must still be black in steps 5–7, and the VAT field black where boxed.
- [ ] **Step 3:** Run `bash scripts/check-commits.sh origin/main HEAD`, push the branch and open a PR. In the body, list the Review Focus items and the tests that cover them.
