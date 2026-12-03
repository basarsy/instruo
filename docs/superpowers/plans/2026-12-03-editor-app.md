# Editor App Implementation Plan (editor, part 2 of 3)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Windows GUI, `instruo-app.exe`, opens a recording, shows every step as it will be exported (sentence and redacted screenshot), and lets the person who recorded it edit sentences, delete, restore and add steps, draw black-out boxes, fill in document details and "always black out" terms, then export Word or Markdown. Edits save automatically and can be undone.

**Architecture:** First, the shared pieces go into the portable crates, so the CLI and the app run one pipeline:
- an OCR word cache (`ocr.json`);
- a `prepare_export` function that builds the redacted session, the document options and the OCR masks;
- `render_step_layout`, which renders a step and returns the crop needed to map clicks back to screen coordinates.

A new crate, `apps/instruo-app`, has a portable library (editor state, undo, autosave, recent-recordings list, coordinate mapping), tested on every platform. On Windows it also has a GUI binary (eframe 0.38 with wgpu, rfd 0.18) that only draws that state.

**Not in this plan (part 3):** recording from the app, the always-on-top recording indicator, and adding `instruo-app.exe` to the release zip.

**Tech Stack:** Rust 2024; eframe 0.38.0 (`default-features = false, features = ["accesskit", "wgpu"]`); rfd 0.18.0 (`default-features = false`). Both are already checked against `deny.toml`: with ISC allowed and no bundled fonts, the result is `advisories ok, bans ok, licenses ok, sources ok`, with no HTTP/TLS crates in the tree.

**Spec:** `docs/superpowers/specs/2026-12-03-step-editor-design.md`. Read the sections "Shape of the app", "Editor screen", "One pipeline for preview and export" and "Safety and failure behaviour". Part 1, the edits pipeline, is merged. Its interfaces are in `crates/instruo-core/src/edits.rs` and `redact.rs`.

## Global Constraints

- The GUI binary is `instruo-app.exe`, built from crate `apps/instruo-app`. It must not be named `instruo.exe` (the CLI's name; Windows file names are case-insensitive).
- Windows subsystem in release builds (no console window): `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`.
- No installer, admin rights or runtime beyond what Windows 10/11 ships.
- Rendering must fall back to software (WARP) when there is no usable GPU: eframe's wgpu backend on DX12, allowing the fallback adapter.
- No bundled fonts. Load `%WINDIR%\Fonts\segoeui.ttf`, falling back to `arial.ttf`. If neither exists, show an rfd message box and exit with code 1.
- `deny.toml`: add `"ISC"` to `[licenses] allow`, with a comment naming `libloading` (wgpu). Nothing else changes, and the HTTP/TLS ban list is untouched.
- `session.json` and screenshots are never modified. `edits.json` is written only through `Edits::save` (atomic). An `edits.json` that won't load opens **read-only** and is never overwritten.
- Previews must use exactly the export code: `prepare_export` plus `render_step_layout`. Nothing in the app renders, crops or masks by itself.
- Automatic redactions (patterns, OCR, field masks) are shown but cannot be removed. Only boxes the user drew can be removed.
- `instruo-core`, `instruo-export` and the `instruo-app` **library** stay platform-independent. eframe, rfd and instruo-capture are `[target.'cfg(windows)'.dependencies]`. On other platforms the binary's `main` prints `instruo-app is Windows-only` and exits with code 1, so the Linux CI job keeps compiling the workspace.
- UI copy is plain words, no jargon. Exact strings are pinned in each task.
- CI gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo deny check`.
- Commits are plain sentences, authored and committed by the repo's git user (`basarsy`), with no AI attribution. `scripts/check-commits.sh origin/main HEAD` must pass.

## Review Focus

- **Closing the window while a sentence is being typed**: the typed text is saved, not lost. Test in Task 3 (`flush_pending_saves_uncommitted_text`).
- **The session folder can't be written to** (read-only share, file locked): edits stay in memory, a red banner says `Changes can't be saved: <reason>`, and nothing crashes. Test in Task 3 (`save_failure_keeps_edits_and_reports_error`).
- **OCR is unavailable on the machine** (no OCR language installed): previews show a banner, and export refuses unless the user ticks "Export without scanning screenshots". Same rule as the CLI. Test in Task 1 (`prepare_export_reports_unscanned_files`) and Task 6 (button state).
- **A drag that is tiny, or ends outside the picture**: clamped to the picture, and ignored if smaller than 4 by 4 screen pixels. Test in Task 2 (`drag_outside_image_is_clamped`, `tiny_drag_is_ignored`).
- **A recording whose screenshots were deleted or moved**: the step shows `Screenshot missing` instead of an image, and the app doesn't crash. Export behaves like the CLI (step without image). Test in Task 2 (`render_layout_missing_file_is_none`) and Task 5 (self-test on a session with a missing PNG).

---

### Task 1: OCR cache and one export pipeline

**Files:**
- Create: `crates/instruo-core/src/ocr_cache.rs` (add `pub mod ocr_cache;` to `lib.rs`)
- Modify: `crates/instruo-core/src/redact.rs` (`OcrWord` gains `Serialize, Deserialize`)
- Create: `crates/instruo-export/src/prepare.rs` (re-export from `lib.rs`)
- Modify: `apps/instruo-cli/src/main.rs` (`export` and `RedactArgs::apply` use `prepare_export`; `mask_screenshot_text` becomes "fill the cache")
- Test: unit tests in both new files; `apps/instruo-cli/tests/edits.rs` keeps passing unchanged

**Interfaces:**
- Produces (`instruo_core::ocr_cache`):
  - `pub const OCR_CACHE_FILE: &str = "ocr.json";`
  - `#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)] pub struct OcrCache { pub format_version: u32, pub files: BTreeMap<String, CachedOcr> }`
  - `pub struct CachedOcr { pub size: u64, pub modified_ms: u64, pub lines: Vec<Vec<OcrWord>> }`. Word bounds are **image pixels**, exactly as `Ocr::read_file` returns them.
  - `impl OcrCache`:
    - `pub fn load(session_dir: &Path) -> OcrCache`: a missing or unreadable file gives `Default`. It is only a cache.
    - `pub fn save(&self, session_dir: &Path) -> io::Result<()>`: atomic.
    - `pub fn lookup(&self, session_dir: &Path, file: &str) -> Option<&[Vec<OcrWord>]>`: a hit only when the PNG's current size and mtime match.
    - `pub fn insert(&mut self, session_dir: &Path, file: &str, lines: Vec<Vec<OcrWord>>) -> io::Result<()>`
    - `pub fn missing(&self, session_dir: &Path, files: &[String]) -> Vec<String>`: files that exist on disk but have no valid cache entry.
  - The cache stores OCR **words**, not masks. Changing terms or patterns re-runs `Redactor::sensitive_words` on cached words, without re-scanning. *(Builder's call allowed by the spec: this makes the spec's "terms in the cache key" unnecessary.)*
- Produces (`instruo_export::prepare`):
  - `pub struct Prepared { pub redacted: Redacted, pub options: ExportOptions, pub unscanned: Vec<String> }`
  - `pub struct DocOverrides { pub doc_number: String, pub revision: String, pub author: String }`. Empty strings mean "use the file's value".
  - `pub fn prepare_export(session_dir: &Path, raw: &Session, edits: &Edits, redactor: &Redactor, exclusions: &Exclusions, ocr: &OcrCache, overrides: &DocOverrides, render: RenderOptions) -> Result<Prepared, EditsError>`, with these rules:
    - It calls `redact_edited`.
    - For every screenshot file of the edited session, it maps cached words to screen coordinates (adds the screenshot origin) and adds `redactor.sensitive_words` rects via `add_rects`.
    - Files that exist but have no cache entry are listed in `unscanned`. Files missing from disk are not.
    - It builds `ExportOptions` with all six document fields passed through `redactor.redact_text` and overrides applied when non-empty. This moves the logic out of the CLI's `export`, unchanged.
    - It never runs OCR itself, because it is portable.
- CLI behaviour after this task:
  - `instruo export` loads `OcrCache`, scans `cache.missing(..)` with `Ocr` (as today, and any OCR failure still stops the export with the existing hint), inserts the results, saves `ocr.json`, then calls `prepare_export`.
  - With `--no-ocr`, it skips scanning and proceeds even if `unscanned` is not empty. Without `--no-ocr`, a non-empty `unscanned` after scanning is an internal error.
  - With `--no-redact`, `prepare_export` gets `Redactor::disabled()` and an empty cache. That is today's behaviour.

- [ ] **Step 1: Write the failing tests**
  - `ocr_cache.rs`:
    - `cache_hit_requires_same_size_and_mtime`: insert for a temp PNG → `lookup` is `Some`; rewrite the PNG with different bytes → `lookup` is `None`, and `missing` lists it.
    - `corrupt_cache_loads_as_empty`: `ocr.json` = `{` → `OcrCache::load` equals `OcrCache::default()`.
    - `save_load_round_trip`.
  - `prepare.rs` (session with two steps sharing nothing, white PNGs, and one cached OCR line `["mail", "jane@example.com"]` at image rect (10,10)-(90,20), screenshot origin (100,200)):
    - `cached_words_become_screen_masks`: the step's mask contains `Rect { left: 110, top: 210, .. }`.
    - `prepare_export_reports_unscanned_files`: the cache covers only the first file → `unscanned == ["shots/0002.png"]`.
    - `missing_png_is_not_unscanned`: delete the second PNG → `unscanned` is empty.
    - `terms_change_without_rescan`: the cache has the word `ASML` and edits have `always_black_out = ["asml"]` → a mask rect for that word, with no OCR call possible (the cache is the only input).
    - `document_fields_are_redacted_and_overridden`: purpose with an email → `[REDACTED]`; overrides `doc_number = "WI-2"` beat the file's `"WI-1"`.
- [ ] **Step 2: Run** `cargo test -p instruo-core ocr_cache` and `cargo test -p instruo-export prepare`. Expected: fails to compile.
- [ ] **Step 3: Implement** the cache, `prepare_export`, and the CLI switch-over. Delete the CLI code that `prepare_export` now owns, leaving no duplicate.
- [ ] **Step 4: Run** `cargo test --workspace --locked`. Expected: all pass, including every existing CLI test in `apps/instruo-cli/tests/edits.rs`.
- [ ] **Step 5: Commit** `Cache OCR words per screenshot and build exports through one prepare step`.

### Task 2: Rendering with layout, and click-to-screen mapping

**Files:**
- Modify: `crates/instruo-export/src/render.rs`
- Test: `render.rs` tests

**Interfaces:**
- Produces:
  - `pub struct RenderedStep { pub image: RgbaImage, pub crop: Rect }`. `crop` is in screen coordinates, before any downscale.
  - `pub fn render_step_layout(session_dir: &Path, step: &Step, mask: &StepMask, opts: RenderOptions) -> Result<Option<RenderedStep>>`. `render_step` becomes a thin wrapper over it, and its output is unchanged.
  - `impl RenderedStep { pub fn image_to_screen(&self, x: f32, y: f32) -> Point; pub fn screen_rect_to_image(&self, r: Rect) -> [f32; 4] }`. These use scale `crop.width() / image.width()`.
  - `pub fn box_from_drag(r: &RenderedStep, a: (f32, f32), b: (f32, f32)) -> Option<Rect>`:
    - It clamps both image points to `[0, width] × [0, height]`, maps them to screen and normalises (any drag direction).
    - It returns `None` if the result is smaller than 4×4 screen pixels.

- [ ] **Step 1: Write the failing tests**:
  - `layout_crop_matches_window`: same fixture as the existing `crops_to_window_when_highlight_inside` → `crop == WIN`.
  - `render_step_unchanged_by_refactor`: `render_step(..)` pixels equal `render_step_layout(..).image`.
  - `downscaled_mapping_round_trips`: a 3200 px wide screenshot with `max_width = 1600` → `image_to_screen(800.0, 0.0).x == crop.left + 1600`.
  - `drag_outside_image_is_clamped`: drag from (-50,-50) to (99999,99999) → the box equals `crop`.
  - `tiny_drag_is_ignored`: a 2×2 screen-pixel drag → `None`.
  - `render_layout_missing_file_is_none`: the screenshot file was deleted → `Ok(None)`.
- [ ] **Step 2: Run** `cargo test -p instruo-export render`. Expected: new tests fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --workspace --locked`. Expected: pass.
- [ ] **Step 5: Commit** `Return the crop with each rendered step so clicks map back to the screen`.

### Task 3: Editor state: edits, undo and autosave (portable library)

**Files:**
- Create: `apps/instruo-app/Cargo.toml` (`[lib] path = "src/lib.rs"`; `[[bin]] name = "instruo-app" path = "src/main.rs"`; library deps `instruo-core`, `instruo-export`, `anyhow`; Windows-only deps `eframe`, `rfd`, `instruo-capture`). Add it to workspace `members`.
- Create: `apps/instruo-app/src/lib.rs`, `apps/instruo-app/src/doc.rs`
- Create: `apps/instruo-app/src/main.rs`. In this task it is only the non-Windows stub and an empty Windows `main` that returns `Ok(())`.
- Modify: `deny.toml` (ISC, see Global Constraints)

**Interfaces:**
- Produces (`instruo_app::doc`):
  - `pub struct Doc` with read access to `session_dir`, `raw: Session`, `edits: Edits`, `read_only: Option<String>` (the reason, when `edits.json` couldn't be loaded), `save_error: Option<String>`.
  - `pub fn Doc::open(session_dir: &Path) -> anyhow::Result<Doc>`:
    - An error when `session.json` can't be loaded.
    - When `edits.json` fails to load or validate, it returns `Ok` with `read_only = Some(<error text>)` and `edits = Edits::for_session`.
  - `pub struct Row { pub entry: usize, pub number: Option<usize>, pub deleted: bool }`, and `pub fn Doc::rows(&self) -> Vec<Row>`. These are all entries in order. `number` counts only shown entries, starting at 1. Deleted entries have `number: None`.
  - Mutations. Each returns `bool` (false and a no-op when `read_only`), pushes one undo snapshot and saves:
    - `set_text(entry, Option<String>)`
    - `delete(entry)`, `restore(entry)`
    - `add_after(entry, text: String, screenshot_from: Option<usize>) -> Option<usize>`: inserts an `Added` entry right after `entry` and returns its index.
    - `add_box(entry, Rect)`, `remove_box(entry, index)`
    - `set_document(DocumentInfo)`, `set_terms(Vec<String>)`
    - `reset_to_recording()`
  - `pub fn undo(&mut self) -> bool`, `pub fn redo(&mut self) -> bool`. Undo is snapshot-based, with a cap of 200 snapshots (the oldest is dropped). Any new mutation clears redo.
  - Pending text (typing doesn't create an undo step per keystroke):
    - `pub fn set_pending_text(&mut self, entry: usize, text: String)` stores without saving.
    - `pub fn commit_pending(&mut self) -> bool` turns pending text into one `set_text`.
    - `pub fn flush_pending(&mut self)` = `commit_pending`, called on close.
  - Saving: every mutation calls `Edits::save`. On error, `save_error = Some(format!("Changes can't be saved: {e}"))` and the edits stay in memory. The next successful save clears it.
  - `pub fn version(&self) -> u64`: increments on every change. The GUI uses it to invalidate previews.

- [ ] **Step 1: Write the failing tests** in `doc.rs` (temp session dir with 3 click steps, no screenshots):
  - `rows_number_only_shown_steps`: delete entry 1 → numbers `[Some(1), None, Some(2)]`.
  - `delete_then_restore_round_trips_file`: after `restore`, the `edits.json` content equals `Edits::for_session` serialized.
  - `undo_redo`: `set_text` → `undo` → text `None` and saved file matches; `redo` → text back.
  - `undo_history_is_capped`: 205 mutations → 200 undos succeed and the 201st returns false.
  - `flush_pending_saves_uncommitted_text`: `set_pending_text(0, "Open **Suppliers**")` then `flush_pending` → reloading `Edits::load` shows that text.
  - `typing_is_one_undo_step`: three `set_pending_text` calls, then `commit_pending` → one `undo` restores `None`.
  - `corrupt_edits_open_read_only_and_file_untouched`: `edits.json` = `{` → `read_only.is_some()`, `delete(0)` returns false, and the file bytes are unchanged.
  - `save_failure_keeps_edits_and_reports_error`: replace `edits.json` with a **directory** of that name (the rename fails) → `delete(0)` returns true, `edits.steps[0].deleted`, and `save_error` starts with `"Changes can't be saved: "`.
  - `add_after_inserts_note`: `add_after(0, "Press **Tab**.".into(), Some(0))` → entry 1 is `Added { screenshot_from: Some(0) }` and rows renumber.
- [ ] **Step 2: Run** `cargo test -p instruo-app`. Expected: fails.
- [ ] **Step 3: Implement** the crate skeleton, `Doc` and the `deny.toml` change.
- [ ] **Step 4: Run** the full gates, including `cargo deny check` → `advisories ok, bans ok, licenses ok, sources ok`.
- [ ] **Step 5: Commit** `Add the editor's document model with undo and autosave`.

### Task 4: Recent recordings and `instruo edit`

**Files:**
- Create: `apps/instruo-app/src/recent.rs`
- Modify: `apps/instruo-cli/src/main.rs` (new `Edit { session: PathBuf }` subcommand)
- Modify: `README.md` (Commands table)

**Interfaces:**
- Produces:
  - `pub struct Recent { pub dir: PathBuf, pub title: String, pub started_at: Timestamp, pub steps: usize, pub edited: bool }`
  - `pub fn recent_sessions(root: &Path, limit: usize) -> Vec<Recent>`: subfolders with a loadable `session.json`, newest `started_at` first. Unreadable folders are skipped silently. `edited` means `edits.json` exists.
  - `pub fn sessions_root() -> Option<PathBuf>` = `%LOCALAPPDATA%\instruo\sessions`.
  - `instruo edit <session>` launches `instruo-app.exe` from the same folder as `instruo.exe`, passing the session path, without waiting. If it's missing, the error is `instruo-app.exe was not found next to instruo.exe`.

- [ ] **Step 1: Write the failing tests**:
  - `recent_sorted_newest_first_and_skips_broken`: three sessions plus one folder with a corrupt `session.json` → the 3 sessions, newest first.
  - `recent_respects_limit`.
  - CLI `edit_without_app_fails_with_message`: copy `env!("CARGO_BIN_EXE_instruo")` into an empty temp folder and run `instruo edit <dir>` from there. (`target/debug` itself contains `instruo-app.exe`, because `cargo test` builds every workspace binary.) Expected: non-zero exit, and stderr contains `instruo-app.exe was not found`.
- [ ] **Step 2: Run** them. Expected: fail.
- [ ] **Step 3: Implement**, and add `instruo edit <session>` to the README Commands table ("Open a recording in the editor").
- [ ] **Step 4: Run** the full gates.
- [ ] **Step 5: Commit** `List recent recordings and add instruo edit`.

### Task 5: The window: home screen, step list, sentence editing, undo

**Files:**
- Create: `apps/instruo-app/src/gui/mod.rs` (the eframe `App`), `gui/fonts.rs`, `gui/home.rs`, `gui/editor.rs` (`#[cfg(windows)]` module tree)
- Modify: `apps/instruo-app/src/main.rs`
- Create: `apps/instruo-app/src/selftest.rs` (portable)

**Interfaces:**
- Consumes: `Doc` and `Row` (Task 3), `recent_sessions` (Task 4), `prepare_export` (Task 1), `render_step_layout` (Task 2).
- Produces (behaviour; exact copy in quotes):
  - **Startup:**
    - `instruo-app.exe [<session-dir>]`. With a path, it opens the editor on that session; without one, it shows the home screen.
    - The window title is `Instruo` on the home screen and `<procedure title> – Instruo` in the editor.
    - The window is 1200×800 at a minimum of 900×600, rendered with wgpu, with the fallback adapter allowed.
    - Fonts are set up as in Global Constraints.
  - **Home screen:**
    - Heading `Your recordings`. Each row shows the title, the date as `YYYY-MM-DD HH:MM` in local time, `N steps`, and `· edited` when edited.
    - Clicking a row opens it. A button `Open a folder…` opens an rfd folder picker.
    - With no recordings, it shows `No recordings yet. Record one with: instruo record`. Part 3 replaces this with a Record button.
  - **Editor screen, left column:**
    - Rows from `Doc::rows()`. A shown step reads `N  <instruction text, one line, truncated>`.
    - A deleted step is a grey line `Deleted · Restore`, where `Restore` is a link.
    - Each shown row has a hover-only `+ Add step here` that calls `add_after(entry, "", screenshot_from: <this step's recorded index if it has a screenshot>)` and selects the new entry.
    - A toolbar has `← Recordings`, `Undo`, `Redo`, `Details` (Task 7), `Export` (Task 7) and a `⋯` menu with `Reset to recording`.
  - `Reset to recording` asks `Discard all edits and go back to the recording as it was recorded?` with buttons `Discard edits` and `Cancel`, then calls `reset_to_recording` (which can be undone).
  - **Editor screen, right column (selected step):**
    - A heading `Step N`, then a multi-line text box pre-filled with `text::instruction_markdown` of the step (or its override). Typing calls `set_pending_text`. Focus loss, Ctrl+Enter or selecting another step calls `commit_pending`.
    - Below it: `Reset text` (`set_text(entry, None)`, disabled without an override) and `Delete step`.
    - Then the screenshot area, which Task 6 fills. In this task, show the placeholder `Preview coming…`.
  - **Shortcuts:** Ctrl+Z / Ctrl+Y act on the Doc, except while the text box has focus, where they edit the text.
  - **Banners at the top of the editor:**
    - read-only: `This recording's edits.json could not be read, so it is open read-only: <reason>`
    - save error: `save_error` text, in red
  - **Close:** `on_exit` calls `flush_pending`.
  - **`--self-test <session-dir>`** (a portable function in `selftest.rs`, run from `main` before any window is created; exit code 0 or 1):
    - opens a `Doc`;
    - runs `prepare_export` with the cached OCR only;
    - renders every shown step with `render_step_layout`;
    - prints `self-test ok: N steps, M images, K missing screenshots`.

    This is the GUI's smoke test in CI and on locked-down machines, without a display.

- [ ] **Step 1: Write the failing tests**:
  - `selftest.rs` `self_test_counts_missing_screenshots`: a 2-step session with one PNG present and one deleted → `Ok("self-test ok: 2 steps, 1 images, 1 missing screenshots")`.
  - Integration test `apps/instruo-app/tests/selftest.rs` (Windows-only, `#[cfg(windows)]`): run `env!("CARGO_BIN_EXE_instruo-app") --self-test <dir>` → exit 0, and stdout starts with `self-test ok:`.
- [ ] **Step 2: Run** them. Expected: fail.
- [ ] **Step 3: Implement** the window. Keep `gui/` free of edit logic: every change goes through `Doc`.
- [ ] **Step 4: Run** the full gates. Then manual: `cargo run -p instruo-app -- <a demo session>` opens. Edit a sentence, close, reopen: the edit is there. Undo works.
- [ ] **Step 5: Commit** `Add the editor window: recordings list, steps and sentence editing`.

### Task 6: Previews, OCR in the background, and drawing boxes

**Files:**
- Create: `apps/instruo-app/src/gui/preview.rs` (worker thread plus texture cache), `apps/instruo-app/src/ocr_job.rs` (portable job logic; on Windows it calls `instruo_capture::Ocr`)
- Modify: `gui/editor.rs`

**Interfaces:**
- Consumes: `Doc::version()`, `prepare_export`, `render_step_layout`, `RenderedStep::{screen_rect_to_image, box_from_drag}`, `OcrCache`.
- Produces (behaviour):
  - **Opening a session:**
    - It starts an OCR job on a background thread: `cache.missing(..)`, scanning each file, `insert` and `save` after each file, plus a progress message to the UI.
    - Banner while running: `Checking screenshots for sensitive text… (k of n)`.
    - On `Ocr::new` failure: `Screenshots can't be checked for sensitive text on this computer: <reason>. Review them yourself before sharing.` Export then needs the explicit choice (Task 7).
  - **Previews:**
    - A worker thread receives `(version, entry)` requests. It runs `prepare_export` (using the current cache) and `render_step_layout` for the selected step, then returns the `RenderedStep`.
    - The GUI keeps a texture per `(version, entry)` and drops stale versions.
    - The preview of the selected step shows a spinner until it is ready. A missing screenshot shows `Screenshot missing`.
    - When OCR finishes a file, the GUI bumps a local `ocr_generation` so previews re-render.
  - **Drawing:**
    - A drag on the preview draws a translucent box while dragging. On release, `box_from_drag` is called; `Some(r)` leads to `doc.add_box(entry, r)`.
    - Boxes the user drew (this entry's `redact_boxes`) are outlined in orange when hovered. Clicking one calls `remove_box`.
    - Automatic masks are drawn as part of the image (black) and have no hover or click.
    - A caption under the image reads: `Drag to black out an area. Click a box you drew to remove it.`
    - An added step without `screenshot_from` shows no image area, only its sentence.

- [ ] **Step 1: Write the failing tests** (portable, in `ocr_job.rs`, with a fake scanner closure instead of `Ocr`):
  - `ocr_job_scans_only_missing_and_saves_each`: 3 files, 1 cached → the scanner is called twice and `ocr.json` is saved after each call (count the saves through the scanner's side effect).
  - `ocr_job_reports_failure_once_and_stops`: the scanner errors on file 2 → the job ends with `Err`, and file 1 stays cached.
  - `ocr_job_progress_messages`: messages `(1, 2)`, `(2, 2)` in order.
- [ ] **Step 2: Run** them. Expected: fail.
- [ ] **Step 3: Implement** `ocr_job` with signature `pub fn run_ocr_job(session_dir: &Path, files: &[String], cache: &mut OcrCache, scan: impl FnMut(&Path) -> anyhow::Result<Vec<Vec<OcrWord>>>, progress: impl FnMut(usize, usize)) -> anyhow::Result<()>`, then the preview worker and drawing.
- [ ] **Step 4: Run** the full gates. Then manual on `scratchpad`'s demo web session:
  - the email is black;
  - drawing a box over the VAT field shows it in the preview immediately, and it survives a restart;
  - the box is removable;
  - the automatic email box is not removable.
- [ ] **Step 5: Commit** `Show steps as they will be exported, check screenshots in the background, and draw boxes`.

### Task 7: Details and export

**Files:**
- Create: `apps/instruo-app/src/gui/details.rs`, `apps/instruo-app/src/gui/export.rs`
- Create: `apps/instruo-app/src/export_job.rs` (portable)
- Modify: `README.md` (new section "The editor")

**Interfaces:**
- Consumes: `Doc::{set_document, set_terms}`, `prepare_export`, `write_docx`, `write_markdown`, `OcrCache`.
- Produces:
  - **Details window** (a modal), with fields in this order: `Title`, `Document number`, `Revision`, `Author`, `Purpose`, `Scope`, `Prerequisites` (the last three multi-line), then `Always black out` (one term per line, with the hint `Words or numbers to hide everywhere, such as a customer name. Not case-sensitive.`).
    - `Save` calls `set_document`, plus `set_terms` if the terms changed. That is a single undo step: add `Doc::set_details(DocumentInfo, Vec<String>)` in Task 7 for this.
    - `Cancel` discards.
  - `pub enum ExportFormat { Word, Markdown }`
  - `pub fn export_edited(session_dir: &Path, doc: &Doc, ocr: &OcrCache, format: ExportFormat, out: &Path, allow_unscanned: bool) -> anyhow::Result<PathBuf>`:
    - It uses `Redactor::new(&[]).with_terms(&edits.redaction.always_black_out)` and empty `Exclusions`, the same defaults as `instruo export` with no flags.
    - It runs `prepare_export`. If `unscanned` is non-empty and `!allow_unscanned`, it fails with `Some screenshots have not been checked for sensitive text yet.`
    - It writes Word to `out` (a file) or Markdown to `out` (a folder), and returns the written path.
  - **Export button:** a menu with `Word document (.docx)` (the default) and `Markdown`.
    - It opens an rfd save dialog (Word) or folder picker (Markdown), defaulting to the session folder and `procedure.docx`.
    - Export runs on a worker thread with a spinner.
    - When done, a message `Exported to <path>` with buttons `Open` (ShellExecute via `rfd`/`std::process::Command::new("explorer")` on the file) and `Show in folder`.
    - If OCR is unavailable or still running, the dialog shows the checkbox `Export without scanning screenshots (I have checked them myself)`. Export is disabled until it is ticked or OCR finishes.

- [ ] **Step 1: Write the failing tests** (portable, `export_job.rs`, same fixtures as Task 1):
  - `export_matches_cli_pipeline`: `export_edited(.., ExportFormat::Markdown, ..)` writes a `procedure.md` equal to `write_markdown` of `prepare_export(..)` called directly with the CLI's defaults: `Redactor::new(&[]).with_terms(terms)`, empty `Exclusions` and `DocOverrides`, `RenderOptions::default()`. Since Task 1, that is the CLI's only path, so equal output means the app and the CLI agree.
  - `export_refuses_unscanned_without_permission`: the cache misses one file → `Err` containing `have not been checked`; with `allow_unscanned = true` → `Ok`.
  - `details_save_is_one_undo_step` (in `doc.rs`): `set_details(..)` then one `undo` → both document and terms are restored.
- [ ] **Step 2: Run** them. Expected: fail.
- [ ] **Step 3: Implement** the job, the details window, the export flow and the README section. The README covers:
  - how to open the editor (`instruo-app.exe`, or `instruo edit <session>`);
  - that edits save automatically to `edits.json`;
  - what can and cannot be removed;
  - export.
- [ ] **Step 4: Run** the full gates. Then manual:
  - fill in Details including a term that appears on screen;
  - export Word;
  - open it: the details are present and the term is blacked out in the text and the image.
- [ ] **Step 5: Commit** `Add document details and export to the editor`.

### Task 8: End-to-end check and PR (controller)

- [ ] **Step 1:** Run `cargo run --release -p instruo-app -- --self-test <scratchpad demo web session>`. Expected: `self-test ok: …`.
- [ ] **Step 2:** Do a manual pass of Tasks 5–7 on a real recording, taking screenshots of the editor for the PR. Also launch it once with `WGPU_ADAPTER_NAME` unset and the GPU driver disabled, if that's possible on the machine. Otherwise note in the PR that the software fallback was not exercised.
- [ ] **Step 3:** Run `bash scripts/check-commits.sh origin/main HEAD`, push `feat/editor-app` and open the PR. In the body, list the Review Focus items with the tests that cover them.
