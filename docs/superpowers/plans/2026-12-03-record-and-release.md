# Record From the App and Release Implementation Plan (editor, part 3 of 3)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Quality Engineer can do everything from `instruo-app.exe`: type a title, press **Record**, do the task, stop, fix the steps and export. They never touch a terminal. The release zip makes the app the obvious thing to double-click. The README describes the product as it now is.

**Architecture:**
- The recorder gains an option to ignore clicks on a given process (the app's own windows).
- The app runs `instruo_capture::record` on a background thread. While recording, its main window turns into a small always-on-top bar with a step counter and a Stop button. On stop, the window returns and the editor opens on the new recording.
- Packaging puts `instruo-app.exe` at the top of the zip and the CLI in `cli\`.
- Fixes the bugs found by hand in part 2 (Turkish "i") and the deferred part-2 minors that can lose work or confuse a user.

**Tech Stack:** Rust 2024, eframe 0.38 (viewport commands for size, position and always-on-top), existing `instruo-capture`. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-03-step-editor-design.md` ("Shape of the app": home screen, recording, packaging; anti-goals). Parts 1 and 2 are merged.

## Global Constraints

- **Binaries:** the GUI is `instruo-app.exe` and the CLI is `instruo.exe`. In the release zip they are `instruo-app.exe` at the top level and `cli\instruo.exe`. The zip also holds `README.md` and `LICENSE` at the top level.
- **CLI behaviour:** `instruo record` behaves exactly as today.
- **No keyboard hook.** Only mouse clicks are hooked. Password fields are never read.
- **Nothing is written outside the session folder**, apart from what the user exports. `session.json` and screenshots are never modified after recording ends.
- **Platforms:** `instruo-core`, `instruo-export` and the `instruo-app` library stay platform-independent. No new third-party crates. The cargo-deny HTTP/TLS ban is untouched.
- **UI copy** is plain words, exactly as pinned in each task.
- **CI gates:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo deny check`, `cargo machete`, and the Linux job (`cargo check --workspace --all-targets` plus tests of `instruo-core`, `instruo-export` and `instruo-app`).
- **Commits:** plain sentences, authored and committed by the repo's git user (`basarsy`), with no AI attribution. `scripts/check-commits.sh origin/main HEAD` must pass.
- **Agents must not send mouse or keyboard input to the desktop**, because the user may be using it. Posting window messages to the app's own window is allowed.

## Review Focus

- **A click on the recording bar or the Stop button** must not become a step. Test in Task 2 (`own_process_clicks_are_ignored`) and Task 3 (the app passes its own process id).
- **Another app owns Ctrl+Shift+F9**: the bar says `Stop with the button below; Ctrl+Shift+F9 is used by another app.` and the Stop button still works. Test in Task 3 (`hotkey_taken_label`).
- **The app is closed while recording**: the recording is stopped and saved, not lost. The next start shows it in Your recordings. Test in Task 3 (`closing_while_recording_stops_and_keeps_the_session`, portable state machine).
- **Recording fails to start** (folder can't be created, hooks refused): the window comes back, and the home screen shows `Recording could not start: <reason>`. Test in Task 3 (`start_failure_returns_home_with_message`).
- **Typed text in the editor survives a crash**: text is committed after 1 s without typing, not only on focus loss. Test in Task 4 (`pending_text_commits_after_idle`).

---

### Task 1: Typing a lowercase "i" with the Turkish Q layout is dropped

**Files:** to be found by diagnosis. Likely `apps/instruo-app/src/gui/*.rs` and/or how egui-winit input reaches `TextEdit`.

**Evidence (from the manual check):**
- Keyboard layout "Turkish Q" (KLID `0000041F`).
- `SendKeys "iIi-wind-Ii"` into an `instruo-app` text field gave `I-wnd-I`: every lowercase `i` was dropped, and capital `I` and other letters arrived.
- The same keys into a plain WinForms `TextBox` gave `iIi-wind-Ii`.
- The bug is in the app or its GUI stack, not in Windows input.

- [ ] **Step 1: Reproduce without global input.** Write a repro script `scripts/repro-turkish-i.ps1`:
  - Start `instruo-app.exe <demo copy>`.
  - Post `WM_KEYDOWN`/`WM_CHAR`/`WM_KEYUP` for `i` (as Windows produces them for the Turkish Q layout, with the layout loaded via `LoadKeyboardLayout("0000041F", KLF_ACTIVATE)` for the posting thread if needed) to the app's window, after clicking a text field is simulated through the same messages.
  - Read the result back from `edits.json` after a commit.
  - If posted messages can't reproduce it, say so and fall back to a minimal eframe example in a scratch folder (outside the repo) that logs the `egui::Event`s it receives for those messages.
  - Record what the app receives: `Event::Text`, `Event::Key`, or nothing.
- [ ] **Step 2: Find the root cause.** Use superpowers:systematic-debugging. Typical suspects:
  - a keyboard shortcut consuming `I`/`i` (e.g. a `consume_key` for `Key::I`);
  - egui-winit filtering text whose key is reported as a different logical key;
  - winit's handling of the dotless/dotted i keys.

  Write down the cause in the report before changing code.
- [ ] **Step 3: Fix at the root**, in our code if the cause is ours. If the cause is in egui/winit, apply the narrowest workaround in our code (e.g. not consuming the key, or translating the raw event). Document the upstream issue in a code comment with the egui/winit version.
- [ ] **Step 4: Regression check.**
  - If the cause is in our code, add a unit test that pins it.
  - Run the repro script: `i`, `ı`, `İ`, `I`, `ş`, `ğ`, `ü`, `ö`, `ç` all arrive in a step's sentence.
  - Also check a US layout: `iI` arrives.
- [ ] **Step 5: Commit** `Accept every letter typed with the Turkish keyboard layout` (or a message naming the real cause).

### Task 2: The recorder can ignore one process's clicks

**Files:**
- Modify: `crates/instruo-capture/src/lib.rs` (`RecordOptions`)
- Modify: `crates/instruo-capture/src/win/mod.rs` (worker: skip clicks whose top-level window belongs to the ignored process)
- Modify: `apps/instruo-cli/src/main.rs` (pass `None`)

**Interfaces:**
- Produces:
  - `RecordOptions { .., pub ignore_process: Option<u32> }`.
  - A click whose top-level window's process id equals `ignore_process` produces no step, no screenshot and no field sampling. It still counts toward nothing, including `max_clicks`.
  - The decision is a pure function `fn ignored(window_pid: u32, ignore: Option<u32>) -> bool` in a portable module of `instruo-capture`, so it can be unit-tested on any platform.

- [ ] **Step 1: Write the failing test** `own_process_clicks_are_ignored`: `ignored(42, Some(42))` is true; `ignored(42, Some(7))` and `ignored(42, None)` are false.
- [ ] **Step 2: Run** `cargo test -p instruo-capture`. Expected: fails to compile.
- [ ] **Step 3: Implement** it, and wire it into the worker where the top-level window's process is already looked up (`GetWindowThreadProcessId`). Pass `None` from the CLI.
- [ ] **Step 4: Run** the full gates. Then run the existing e2e script `scripts/e2e.ps1` on the CI runner (it runs in CI on the PR; agents must not run it locally because it moves the mouse).
- [ ] **Step 5: Commit** `Let a recording ignore clicks on one process's windows`.

### Task 3: Record from the app

**Files:**
- Create: `apps/instruo-app/src/recording.rs` (portable state machine)
- Create: `apps/instruo-app/src/gui/record.rs` (the bar and the recording thread)
- Modify: `apps/instruo-app/src/gui/home.rs`, `gui/mod.rs`
- Modify: `apps/instruo-app/Cargo.toml` (only if a used dependency is missing)

**Interfaces:**
- Consumes: `instruo_capture::{record, RecordOptions, RecorderEvent, StopFlag, STOP_HOTKEY_LABEL}`, `recent::sessions_root`, `instruo_core::local_stamp_now`.
- Produces (portable `recording.rs`):
  - `pub enum RecState { Idle, Starting, Recording { steps: usize, hotkey: bool }, Stopping, Done(PathBuf), Failed(String) }`
  - `pub struct Recorder` with:
    - `fn start(&mut self) -> bool`
    - `fn on_started(&mut self, hotkey: bool)`
    - `fn on_step(&mut self)`
    - `fn request_stop(&mut self) -> bool`
    - `fn on_finished(&mut self, result: Result<PathBuf, String>)`
    - `fn label(&self) -> String`
    - `fn state(&self) -> &RecState`
  - All the logic the GUI needs, with no threads and no egui.
  - Labels (exact):
    - Recording with the hotkey: `Recording… {n} steps · Stop: Ctrl+Shift+F9` (`1 step` singular).
    - Without the hotkey: `Recording… {n} steps · Stop with the button below; Ctrl+Shift+F9 is used by another app.`
    - Starting: `Starting…`. Stopping: `Saving…`.
    - Failed: `Recording could not start: {reason}`.
  - `pub fn new_session_dir(root: &Path, stamp: &str) -> PathBuf` = `root.join(stamp)`.
- Produces (behaviour):
  - **Home screen, top:**
    - A title field with the hint `What are you documenting? (for example: Register a new supplier)` and a large `Record` button. Empty title → `Untitled procedure`.
    - Below it, a line in weak text: `Instruo records your clicks and takes screenshots. It does not record what you type with the keyboard, except the final text of fields you click into, and never passwords.`
    - Then `Your recordings` as before. The old `No recordings yet. Record one with: instruo record` text becomes `No recordings yet.`
  - **Record:**
    - Creates `sessions_root()/<local_stamp_now()>`.
    - Starts `record` on a thread with `ignore_process: Some(std::process::id())` and a `StopFlag`. Events go to the UI through a channel.
    - The main window remembers its size and position, then becomes a 420×64 always-on-top bar near the top-right of the current monitor (`ViewportCommand::InnerSize`, `OuterPosition`, `WindowLevel::AlwaysOnTop`, no resize). It shows `label()` and a `Stop` button.
  - **Stop** (button, hotkey, or the recorder ending by itself):
    - The flag is set. The window shows `Saving…` until `record` returns, then restores size, position and normal level.
    - It opens the editor on the new session. With 0 steps it goes back home with `Nothing was recorded.` and deletes the empty session folder.
  - **Closing the window while recording:** stop, wait up to 10 s for `record` to save, then exit. The session stays.
  - **Start failure:** restore the window and show the `Failed` label on the home screen in red.
  - **Recording ends by itself** (`duration`/`max_clicks`, which the app does not set): handled the same as Stop.

- [ ] **Step 1: Write the failing tests** in `recording.rs`:
  - `labels_follow_state` (all labels above, including the `1 step` singular);
  - `hotkey_taken_label`;
  - `start_failure_returns_home_with_message`: `on_finished(Err("x"))` from Starting → `Failed("x")` and `label()` is `Recording could not start: x`;
  - `stop_is_idempotent`: `request_stop` twice → second returns false;
  - `closing_while_recording_stops_and_keeps_the_session`: `request_stop` then `on_finished(Ok(dir))` → `Done(dir)`;
  - `new_session_dir_uses_stamp`.
- [ ] **Step 2: Run** `cargo test -p instruo-app recording`. Expected: fails.
- [ ] **Step 3: Implement** the state machine, then the GUI. On Windows, call `instruo_capture::enable_dpi_awareness()` at startup before eframe if it isn't already done. The recorder and the window must agree on physical pixels.
- [ ] **Step 4: Run** the full gates. Then launch the app with no arguments and check it is alive after 5 s. An agent can't click Record without sending input, so the controller checks recording by hand in Task 6.
- [ ] **Step 5: Commit** `Record from the app: a Record button, a small bar while recording, and the editor afterwards`.

### Task 4: Editor fixes that protect work and reduce confusion

**Files:** `apps/instruo-app/src/doc.rs`, `gui/editor.rs`, `gui/canvas.rs`, `gui/fonts.rs`, plus small portable helpers with tests.

**Interfaces / behaviour:**
- **Idle commit.** Pending sentence text is committed after 1 s without a keystroke, as one undo step per typing burst. This is the portable `Doc::commit_pending_if_idle(now: Instant, idle: Duration) -> bool` plus a `last_typed` timestamp set by `set_pending_text`. The GUI calls it each frame and requests a repaint 1 s after the last keystroke.
- **Reset text** is enabled while pending text exists, and acts in one click: it commits, then resets.
- **Selection after undo/redo/reset** follows the same step. Track the selection as `(StepSource, occurrence)` and re-resolve it to an entry index after each change. Use a portable helper `fn find_entry(edits: &Edits, key: &(StepSource, usize)) -> Option<usize>`. If the step no longer exists, select the nearest selectable row.
- **Drawn boxes on a shared screenshot.** On any step that shows a screenshot file, every drawn box stored for that file is outlined on hover and removable. That covers boxes from other entries, deleted ones included. Removing calls `Doc::remove_box(owner_entry, index)`. Add a portable helper `fn drawn_boxes_for_file(edits: &Edits, raw: &Session, file: &str) -> Vec<(usize /*entry*/, usize /*index*/, Rect)>`.
- **Fonts.** After Segoe UI and Segoe UI Symbol, also load whichever of `msyh.ttc` (Microsoft YaHei), `YuGothM.ttc` (Yu Gothic) and `malgun.ttf` (Malgun Gothic) exist in `%WINDIR%\Fonts`, as fallbacks. A missing file is skipped silently.

- [ ] **Step 1: Write the failing tests**:
  - `pending_text_commits_after_idle`: `set_pending_text` at t0; `commit_pending_if_idle(t0+0.5s)` is false; `commit_pending_if_idle(t0+1.1s)` is true and the text is saved.
  - `typing_burst_is_one_undo_step` (three `set_pending_text` calls within 1 s, then idle commit, then one undo restores the previous text).
  - `selection_follows_step_after_undo` (`find_entry` after undoing an `add_after` above the selection).
  - `drawn_boxes_for_shared_file` (two entries showing `shots/0002.png`, a box on one, a box on a deleted third → all listed with their owners).
- [ ] **Step 2: Run.** Expected: fails.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the full gates, then the launch check.
- [ ] **Step 5: Commit** in two or three plain-sentence commits (idle commit and Reset; selection; shared boxes and fonts).

### Task 5: Release packaging, visible self-test output, version 0.2.0, and an up-to-date README

**Files:** `.github/workflows/release.yml`, `.github/workflows/ci.yml` (`release-build`), `apps/instruo-app/src/main.rs`, `apps/instruo-cli/src/main.rs` (`instruo edit` lookup), every crate's `Cargo.toml` (version), `Cargo.lock`, `README.md`.

**Behaviour:**
- **Release zip** `instruo-vX-windows-x64.zip` holds `instruo-vX-windows-x64/instruo-app.exe`, `README.md`, `LICENSE` and `cli/instruo.exe`. CI's `release-build` artifact holds the same two exes. The release job builds both (`-p instruo-cli -p instruo-app`) and keeps the SHA-256 file as today.
- **`instruo edit`** looks for `instruo-app.exe` next to `instruo.exe`, then in the parent folder (zip layout). The not-found error stays as is. Test: copy `instruo.exe` into `<tmp>/cli/` and an empty file named `instruo-app.exe` into `<tmp>/`. The lookup helper `fn find_app(exe: &Path) -> Option<PathBuf>` finds the parent one (unit test of the helper, not a spawn).
- **`--self-test` output is visible from a terminal** in release builds: in self-test mode, call `AttachConsole(ATTACH_PARENT_PROCESS)` before printing. If there is no parent console, keep writing to the inherited handles so redirection works. The output text is unchanged.
- **Versions:** all workspace crates `0.1.0` → `0.2.0`. The release check reads `apps/instruo-cli/Cargo.toml`.
- **README**, brought fully up to date. Every section must match the code at the end of this plan:
  - **Title area:**
    - Lead with the app: record → fix → export without a terminal.
    - A **Start here** line: unzip, double-click `instruo-app.exe`.
    - The CLI moves to a later "Command line" section.
  - **What you get:** keep the images.
  - **Install:** the zip layout above. Windows 10/11 x64, no installer, no admin rights. Building from source with `cargo build --release -p instruo-app -p instruo-cli`. Remove "until the next release, build from source".
  - **Status:** the editor is complete (parts 1–3). Version 0.2.0.
  - **The editor:** Record / the bar / stop / edit / details / export, plus the idle autosave. Keep the existing safety bullets (read-only, other window, `ocr.json` sensitivity).
  - **Command line:** the existing Commands table, `instruo edit`, Edited recordings, Redaction (unchanged facts).
  - **Architecture:** add `apps/instruo-app` (library: doc, recording, export_job, ocr_job, recent, selftest; Windows GUI) and the shared `prepare_export` pipeline.
  - **CI gates:** add `cargo machete`, and the Linux job now testing `instruo-app`. Mention the release zip contents.
  - **Known limitations:** retitle from "(M1)" to the current state. Remove fixed items. Add:
    - the stop hotkey can be taken by another app (use the Stop button);
    - the WARP fallback is untested on GPU-less machines;
    - the app can't record keyboard-only steps.
  - **Roadmap:** item 1 (editor) is done. Renumber the rest. Add reordering and re-cropping steps as the next editor features.

- [ ] **Step 1: Write the failing tests**: `find_app_in_parent_folder`, `find_app_next_to_exe`.
- [ ] **Step 2: Run** them. Expected: fail.
- [ ] **Step 3: Implement**, including the workflows, versions and README.
- [ ] **Step 4: Run** the full gates. Then:
  - in `cmd /c`, `target\release\instruo-app.exe --self-test <demo copy>` prints `self-test ok: …`;
  - build the zip layout locally with the same PowerShell as the workflow, unzip it, run `cli\instruo.exe --version` (expect `instruo 0.2.0`), and run `instruo-app.exe --self-test` from it.
- [ ] **Step 5: Commit** `Ship the editor in the release zip as version 0.2.0` and `Bring the README up to date with the editor`.

### Task 6: End-to-end check and PR (controller)

- [ ] **Step 1:** Ask the user for a few minutes of mouse and keyboard. Then:
  - Record from the app on the demo web form (`scripts/demo/supplier-form.html` in an Edge app window). Check that the bar appears, clicks on the bar are not recorded, and Stop opens the editor with the steps.
  - Type Turkish letters into a sentence.
  - Export Word.
- [ ] **Step 2:** Push `feat/record-and-release` and open the PR.
- [ ] **Step 3:** After merge, and only with the user's go-ahead, the user pushes tag `v0.2.0` to publish the release.
