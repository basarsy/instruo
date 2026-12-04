# Instruo

Formerly `sop-recorder`.

Do a task on your computer once and get a step-by-step work instruction
(SOP) with annotated screenshots. Record the task, fix the steps and
export a Word document, all in one window, without a terminal.

**Start here:** download the zip from
[Releases](https://github.com/basarsy/instruo/releases), unzip it and
double-click `instruo-app.exe`.

A [command-line tool](#command-line) is included for scripting.

## What you get

Each click becomes a numbered step: an instruction written from the
control's UI Automation name and type, and a screenshot cropped to the
window with the control outlined in red. These are real, unedited exports
(the recording scripts are in [`scripts/demo.ps1`](scripts/demo.ps1)).

> **4.** Type **"\[REDACTED\]"** into the **Contact email** field.
>
> ![Step 4: the Contact email field outlined in red, its value blacked out](docs/images/step-type-redacted.png)

The email address is replaced in the text and blacked out in the
screenshot (see [Redaction](#redaction)).

> **7.** Click the **Submit** button.
>
> ![Step 7: the Submit button outlined in red](docs/images/step-click-submit.png)

<details>
<summary>A desktop app: Windows Calculator</summary>

> **6.** Click the **Equals** button.
>
> ![Step 6: the Equals button outlined in Windows Calculator](docs/images/step-calculator.png)

</details>

## Install

Download `instruo-v0.2.1-windows-x64.zip` (the version changes with each
release) from [Releases](https://github.com/basarsy/instruo/releases),
with its `.zip.sha256` checksum, and unzip it anywhere. It contains:

```
instruo-v0.2.1-windows-x64\
  instruo-app.exe     the app: double-click it
  README.md
  LICENSE
  cli\
    instruo.exe       the command line, for scripting
```

Windows 10 or 11, x64. There is no installer and no admin rights are
needed. Each program is a single file; delete the folder to remove it.
Recordings stay in `%LOCALAPPDATA%\instruo\sessions\` until you delete
them.

The programs are not code-signed, so on first start Windows SmartScreen
may show "Windows protected your PC": click **More info**, then **Run
anyway**. On a managed laptop, IT policy may need to allow them.

To build it from source instead, see [Building](#building).

## Status

Version 0.2.1. The editor is complete: you can record, fix the steps and
export, all from the app. The command line records and exports the
same recordings.

## Principles

- **Local only.** Recordings are saved in `%LOCALAPPDATA%\instruo\sessions\`.
  Nothing is uploaded. AI rewording, if it is ever added, will be optional
  and pluggable (a local model or an endpoint the user configures).
- **No keyboard hook.** Only mouse clicks are hooked. Typed text is
  recovered by re-reading the value of the last clicked field through UI
  Automation when the user moves on. Password fields are never read, and
  stored values are capped at 500 characters.
- **Accurate text without AI.** UI Automation supplies the control type and
  label, so templates produce precise sentences such as "Click the **Save**
  button" or "Type **"PN-1234"** into the **Part number** field."
- **Fits controlled documents.** The Word export includes a
  document-control block (number, revision, author, reviewer, approver,
  effective date), Purpose/Scope/Prerequisites placeholders, the procedure,
  and a revision history.

## The editor

`instruo-app.exe` opens on a list of your recordings.

![The home screen: a title field, the Record button and the list of recordings](docs/images/app-home.png)

**Record**

1. Type what you are documenting (for example "Register a new supplier")
   and click **Record**. An empty title becomes "Untitled procedure".
2. The window shrinks to a small bar at the bottom of the screen, just
   above the taskbar, that stays on top of other windows. It shows the
   number of steps recorded so far and the stop hotkey. The bar is left
   out of the screenshots (on Windows 10 version 2004 and later).
3. Do the task. Clicks on Instruo's own window, including the bar, are not
   recorded.
4. Click **Stop** on the bar, or press **Ctrl+Shift+F9**. The recording is
   saved and opens in the editor. If nothing was recorded, the app goes back
   to the list and says "Nothing was recorded."

Closing the window while recording stops the recording and keeps what was
recorded. If recording fails, the app goes back to the list and shows why;
if it had already started, what was recorded so far is kept.

**Open an existing recording** by clicking it in **Your recordings**, with
**Open a folder…**, or from the command line with `instruo edit <session>`.

**Edit**

![The editor: the steps on the left, with a deleted step that can be restored and an added step; the selected step's sentence and its screenshot, with blacked-out fields, on the right](docs/images/app-editor.png)

The left side lists the steps as they will be exported. Click a step to:

- change its sentence (**Reset text** puts the recorded sentence back);
- **Delete step**. Deleted steps stay in the list as "Deleted · Restore";
- add a step after it (**+ Add step here**, shown when you point at a step);
- drag on its screenshot to black out an area. Click a box you drew to
  remove it. A box is drawn on the screenshot, so it is shown, blacked out
  and can be removed on every step that uses that screenshot.

**Undo** and **Redo** (Ctrl+Z, Ctrl+Y) cover every edit. **Reset to
recording** (under **⋯**) discards all edits.

Edits save automatically to `edits.json` in the recording's folder; there
is no Save button for steps. Typed text is saved one second after you stop
typing, as one undo step, so a crash loses at most the last second.

Black-outs found automatically (email addresses, card numbers, IBANs, VAT
numbers, text found by OCR) cannot be removed in the editor. To stop blacking out one of
your "always black out" terms, remove it in **Details**.

**Details**

**Details** holds the title, document number, revision, author, Purpose,
Scope and Prerequisites, plus **Always black out**: words or numbers to hide
everywhere, such as a customer name (not case-sensitive). Changes there are
kept when you click **Save** in that window.

![The Details window: title, document number, revision, author, Purpose, Scope, Prerequisites and Always black out](docs/images/app-details.png)

**Export**

**Export** writes a **Word document (.docx)** (`procedure.docx` by default)
or **Markdown** (a new `procedure` folder inside the folder you pick),
through the same pipeline and redaction as `instruo export`. When the
recording opens, its screenshots are checked for sensitive text in the
background ("Checking screenshots for sensitive text…"). Screenshots that
have not been checked are only written if you tick "Export without
scanning screenshots (I have checked them myself)". After exporting,
**Open** opens the document and **Show in folder** shows it in Explorer.

**Safety**

- The recording itself (`session.json` and the screenshots) is never
  changed. Only `edits.json` is written.
- If `edits.json` cannot be read, the recording opens read-only and the
  file is never overwritten.
- If the recording is changed in another window (for example, the same
  recording open twice), the editor stops saving and says "This recording
  was changed in another window. Reopen it to continue." Nothing is
  overwritten.
- `ocr.json` in the recording's folder stores the screen text read by OCR.
  It is as sensitive as the screenshots in `shots/`.

## Command line

`instruo.exe` is in the `cli` folder of the zip. Run it from a terminal.

```
cli\instruo.exe record --title "Submit a change request"     # do the task, then Ctrl+Shift+F9
cli\instruo.exe export <session-dir> --doc-number WI-QA-0042 --revision A --author "J. Doe"
```

| Command | What it does |
|---|---|
| `instruo record [--title T] [--out DIR] [--duration SECS] [--max-clicks N]` | Record until Ctrl+Shift+F9, Ctrl+C, or a limit |
| `instruo export <session> [--docx FILE] [--md DIR] [--doc-number] [--revision] [--author] [--full-screen] [--ignore-edits]` | Export (defaults to `<session>/procedure.docx`) |
| `instruo show <session> [--ignore-edits]` | Print the steps (with edits applied) |
| `instruo edit <session>` | Open a recording in the editor |

`instruo edit` looks for `instruo-app.exe` next to `instruo.exe`, then one
folder up (where the zip puts it).

`instruo-app.exe --self-test <session>` opens a recording and renders each
step the way the editor and the export do, without opening a window or
changing the recording, then prints `self-test ok: …`. It is a quick check
that the app works on a machine. Run it as
`cmd /c "instruo-app.exe --self-test <recording folder>"`: PowerShell does
not wait for windowed programs like `instruo-app.exe`, so its output would
be lost.

### Edited recordings

An `edits.json` next to `session.json` (written by the [editor](#the-editor)) is
applied by `export` and `show`: deleted, reworded and added steps,
black-out boxes, document details and extra black-out terms. The recording
itself (`session.json` and the screenshots) is never changed.
`--ignore-edits` exports the recording as recorded. Edited text and
document details are redacted like recorded text. An `edits.json` that
cannot be read stops the command; it is never replaced.

### Redaction

Exports are redacted by default. The recorded session is never changed, so
you can export again with different settings.

- Email addresses, payment card numbers (Luhn-checked), IBANs
  (checksum-checked) and VAT numbers (the EU formats plus the UK, Norway and
  Switzerland, with the country code in capitals) are replaced with `[REDACTED]` wherever they appear in
  the document: typed values, control labels, window titles and the title.
- A field that one of these values was typed into is blacked out in every
  screenshot of that app, following the window if it moved.
- Every screenshot is scanned with Windows' built-in OCR (on-device, no
  network), and matching text is blacked out wherever it appears on
  screen. If OCR is unavailable (no OCR language installed) or fails, the
  export stops instead of writing unscanned images. `--no-ocr` skips the
  scan.
- `--redact-pattern REGEX` adds your own patterns, for example
  `--redact-pattern 'EMP-\d{5}'`. Repeatable.
- `--exclude-window TEXT` (title contains TEXT, case-insensitive) and
  `--exclude-process EXE` black out whole screenshots of matching windows
  and replace their window title, control labels and typed values. Both are
  repeatable.
- Terms added under "Always black out" in the editor (stored in
  `edits.json`) are replaced wherever they appear in the document, ignoring
  case, and blacked out in screenshots by OCR. Use them, or
  `--redact-pattern`, for names the built-in patterns cannot know, such as
  a customer name.
- `--no-redact` turns off the patterns and the "always black out" terms.
  Exclusions still apply.

OCR reduces the risk but does not remove it: it can misread or miss text,
especially very small, stylized or low-contrast text, and it only finds
what the patterns describe (a customer name needs an "always black out"
term or your own `--redact-pattern`). Review the images before sharing a
document.

## Architecture

```
crates/
  instruo-core     session model (session.json), edits (edits.json), click normalization, step text templates, redaction   (platform-independent)
  instruo-capture  Windows recorder: WH_MOUSE_LL hook thread -> channel -> worker (UIA + GDI screenshot) + field sampler thread; on-device OCR for redaction
  instruo-export   prepare_export (edits + redaction + cached OCR), cropping/highlighting, DOCX (docx-rs) and Markdown writers
apps/
  instruo-cli      `instruo` binary
  instruo-app      `instruo-app` binary: a library (doc, recording, export_job, ocr_job, recent, selftest; platform-independent)
                   and a Windows GUI (egui/eframe) on top of it
```

The app and `instruo export` share one export pipeline: `prepare_export`
applies the edits, redacts the text and builds the screenshot masks from
the cached OCR results in `ocr.json`. Both therefore write the same
document for the same recording. The GUI holds no edit logic of its own;
every change goes through the library's `Doc`, which is tested on Linux
and Windows.

Capture pipeline, per click:

1. The **hook thread** (which runs a message loop, required for `WH_MOUSE_LL`) only
   timestamps the button-down event and sends it over a channel. Doing more work
   there would stall input for the whole system. The thread also owns the
   `RegisterHotKey` stop hotkey.
2. The **worker** (COM MTA) works through each click:
   - queries `ElementFromPoint` for the clicked element's name, type and bounds;
   - captures the monitor with GDI;
   - gets the top-level window's title, process and DWM frame bounds.

   The hook does not hold the click back, so the target app handles it at the
   same time. Capture is fast and happens on button-down, while most controls
   act on button-up. Clicks that act on button-down (for example, opening a
   menu) can occasionally show the resulting state.

   Chromium-based apps (Edge, Chrome, Teams, Electron apps) build their UI
   Automation tree only when first asked about a point in their page, and
   answer that first question with a pane covering the whole page. So on the
   first click into each page, a lookup that returns a pane or document
   covering most of the window under the click is repeated every 10 ms, for
   up to 200 ms, until the clicked element appears. Later clicks are not
   delayed, and that wait does not count towards a late read (below).
3. **Typed text.** The field's starting value is read first thing when its
   click is handled, and the field is then handed to a **sampler thread**
   that reads it every 30 ms, however long the worker takes with the rest of
   the click. The next click records the last value read *before* it went
   down, so text survives even when that click clears the field (for
   example, a "Send" button). If the starting value is read more than 150 ms
   after the click (for example, the first click into an app while UI
   Automation connects to it), the user may already have typed, so any
   non-empty value is reported as typed text. Set `INSTRUO_TRACE_TIMING=1` to
   print how long each phase of each click took.
4. **Checkboxes.** Whether a clicked checkbox is ticked is read when the user
   moves on (at the next click, or on stop), because the app handles the
   click in parallel. The step then says "Tick" or "Untick"; if the state
   can't be read, or the box is in the mixed state, it says "Tick or untick".
5. A **writer thread** encodes and saves the PNGs, so encoding never delays
   the next click.
6. On stop, click pairs within the system double-click time are merged, a
   click into a field followed by the text typed into it becomes one "Type …"
   step, and unused screenshots are deleted.

The process is per-monitor-v2 DPI aware, so hook coordinates, UI Automation
rectangles and screenshots share one physical pixel space. The app draws
with the GPU and falls back to Windows' software renderer (WARP) when no
GPU adapter can draw the window.

## Building

Requirements: Rust (stable) and the MSVC build tools (the "Desktop development with C++" workload).

```
cargo build --release -p instruo-app -p instruo-cli
cargo test --workspace
```

Both programs end up in `target\release\`.

## CI gates

Every PR must pass the single required check **CI OK**, which depends on:

| Gate | What it enforces |
|---|---|
| Format & unused deps | `cargo fmt --check`, `cargo machete` |
| Clippy & docs (Windows) | clippy and rustdoc with warnings denied |
| Tests (Windows) | `cargo test --workspace` |
| Portable crates (Linux) | `instruo-core`, `instruo-export` and the `instruo-app` library stay platform-independent and their tests pass; the whole workspace compiles |
| End-to-end capture (Windows) | `scripts/e2e.ps1` records a scripted session on a real desktop and checks the steps, password redaction and exports; `scripts/e2e-edge.ps1` records the first click into fresh Edge windows (the field is named, typed text kept, a prefilled field not reported as typed) |
| Licenses, advisories & bans | `cargo deny check`: permissive licenses only, RustSec advisories, crates.io only, and **no HTTP/TLS client crates** (the recorder must not be able to send data anywhere) |
| Commit authorship & attribution | `scripts/check-commits.sh`: commits authored and committed by the owner, no AI attribution or co-author trailers |

Also included:
- The toolchain is pinned in `rust-toolchain.toml`.
- Actions are pinned to commit SHAs and updated by Dependabot.
- A daily workflow re-checks advisories.
- Every push to `main` builds release binaries as an artifact, laid out
  like the zip (`instruo-app.exe` and `cli\instruo.exe`).
- Pushing a `v*` tag that matches the `instruo-cli` version publishes a GitHub
  release with the zip (`instruo-app.exe`, `README.md`, `LICENSE` and
  `cli\instruo.exe`) and its SHA-256.

Run the gates locally:

```
cargo fmt --all --check
cargo machete               # cargo install --locked cargo-machete
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check            # cargo install --locked cargo-deny
powershell -ExecutionPolicy Bypass -File scripts/e2e.ps1 -Exe target/debug/instruo.exe   # hands off the mouse
```

`scripts/demo.ps1` records real apps (a web form in Edge, Calculator,
Notepad) and exports them; it is how the images above were made. It also
takes over the mouse and keyboard:

```
powershell -ExecutionPolicy Bypass -Command "& .\scripts\demo.ps1 -Exe target\release\instruo.exe -Scenario web,calculator"
```

## Known limitations

- Steps done only with the keyboard are not recorded, in the app or on the
  command line: only clicks are. Text typed into a field and then left
  with Tab instead of a click is recorded at the next click.
- Text typed into document-style editors (for example Windows 11 Notepad)
  is not recorded; only single-value fields are read.
- WinUI 3 apps (for example Windows 11 Notepad) can report the wrong
  control for menu clicks, and menus opened from them show as a
  location-only step.
- A checkbox whose state can't be read through UI Automation, or that is in
  the mixed state, is written as "Tick or untick".
- Apps without UI Automation support (Citrix/RDP sessions, some legacy or
  custom-drawn UIs) produce location-only steps.
- Screenshot redaction depends on OCR, which can miss small or unusual
  text; review images before sharing a document.
- The steps shown while recording (the count on the bar, and the list
  printed by `instruo record`) are every click as it happens. When the
  recording is saved, double-clicks are merged, a click into a field is
  merged with the text typed into it, and checkboxes get "Tick" or "Untick".
  The editor can therefore show fewer steps, worded more precisely.
- Another app can already be using Ctrl+Shift+F9. The bar then says so;
  stop with the **Stop** button instead.
- The software renderer used on machines without a usable GPU (WARP) has
  not been tested on such a machine yet.

## Roadmap

1. Editor: reorder steps and re-crop screenshots.
2. Optional AI pass to polish wording and draft Purpose/Scope (local model
   or a configured endpoint).
3. Voice narration with local Whisper.
4. Re-record and diff to produce a new revision when the UI changes.

## License

[MIT](LICENSE)
