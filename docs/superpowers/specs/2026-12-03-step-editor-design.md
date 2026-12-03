# Step editor: design

Status: draft for review · 2026-12-03 · Roadmap item 1

## Intent

A Quality Engineer records a task with Instruo and wants to send out a
clean work instruction. Today the only way to fix what the recorder got
wrong is to edit `session.json` by hand or accept it. The editor is a quick
review-and-fix pass over a fresh recording, done by **the person who just
recorded it**, followed by export.

The idea came from a Quality Engineer in a large, security-conscious
semiconductor-equipment company who asked for something **easy to use**.
That sets the bar: someone who has never opened a terminal must be able to
record, fix and export, on a locked-down corporate laptop.

## Goals (version 1)

Each one fixes a problem seen in the trial runs or listed as a known
limitation:

| Capability | Problem it fixes |
|---|---|
| Edit a step's sentence | Wrong or vague text: "Click the **Close** button" for a menu, "Tick or untick", location-only steps ("Click in the **PopupHost** window…") |
| Delete a step | Misclicks and clicking around while looking for something |
| Add a step (text, optionally with a nearby step's screenshot) | Missing steps: fields reached with Tab, keyboard shortcuts |
| Show what will be blacked out, and draw extra boxes | OCR misses text; names and part numbers no pattern catches |
| Fill in document details (number, revision, author, Purpose, Scope, Prerequisites) | Today these are CLI flags or `[To be completed]` placeholders |
| Record and export from the app | No terminal needed at any point |

## Non-goals (version 1)

- Reordering steps (a recording is already in the order the task was done).
- Manual re-cropping (the automatic crop is good since #12).
- Arrows, callouts or notes drawn on screenshots.
- Editing several recordings, templates, or a recording library beyond a
  "recent recordings" list.
- AI rewording (roadmap item 2).

The edit format below must not rule these out. Reordering in particular
should be a small addition later.

## Anti-goals (failure even if it works)

- **The recording is changed.** `session.json` and the screenshots are
  never modified. Every edit can be undone, back to the raw recording.
- **The editor shows one thing and the export contains another.** Previews
  must use the same text, crop and redaction code as the export.
- **The app can reach the network.** The privacy guarantee stays enforced
  by `cargo deny` (no HTTP/TLS crates), with no exceptions.
- **It needs an installer, admin rights, or a runtime** (no WebView2, .NET
  or VC++ redistributable beyond what Windows 10/11 ships).
- **Work is lost.** A crash or closing the window never loses edits.
- **Redaction can be skipped by accident.** Edited and added text goes
  through the same pattern redaction as recorded text.

## Constraints

- Windows 10/11 x64; per-monitor DPI aware, like the recorder.
- Pure Rust; the existing CI gates (fmt, clippy `-D warnings`, tests,
  Linux portability of `instruo-core`/`instruo-export`, cargo-deny, commit policy)
  apply unchanged.
- Permissive licences only (deny.toml).
- Has to run where GPU drivers are poor (VMs, remote desktops): rendering
  must fall back to software.

## Approaches considered

| | Approach | Trade-off |
|---|---|---|
| **A (chosen)** | **egui/eframe**, pure Rust, shipped in the same zip | Single toolchain; no browser engine; reuses `instruo-export` rendering directly; network ban stays checkable. Looks plainer than a web UI. |
| B | Tauri 2 (the roadmap's original pick) | Most polished UI, but adds an npm front end, depends on WebView2, and its embedded browser can make network requests, so the offline guarantee is no longer something the build checks. |
| C | Local web page served by `instruo`, or Slint, or native WinUI | Dropped: a local HTTP server conflicts with the privacy stance; Slint's licence isn't permissive; WinUI ties all UI code to Windows. |

The user left the choice to us. A was picked for the target environment:
locked-down laptops where a single exe without new runtimes has the best
chance of being allowed, and confidential screenshots where "can't reach
the network" must be easy to show to a security reviewer.

## Design

### Shape of the app

- A second binary, **`instruo-app.exe`**, built as a GUI (Windows
  subsystem, so no console window) from a new crate `apps/instruo-app`.
  It ships in the release zip next to the CLI, `instruo.exe`, which stays
  for scripting and CI. The two names must differ by more than case,
  because Windows file names are case-insensitive. The release zip has to
  make the GUI the obvious thing to double-click (for example, a short
  "Start here" line in the README, or the CLI in a `cli\` subfolder).
  The exact packaging is left to the builder.
- **Home screen**: a title field and a big **Record** button, plus a list
  of recent recordings (from `%LOCALAPPDATA%\instruo\sessions`, newest
  first), each opening in the editor.
- **Recording**: the app minimises itself, calls `instruo_capture::record` on a
  background thread, and shows a small always-on-top "Recording… N steps ·
  Stop (Ctrl+Shift+F9)" indicator. Clicks on the app's own windows are not
  recorded. On stop, the app restores itself and opens the editor on the
  new recording.
- `instruo record` (CLI) is unchanged. `instruo edit <session>` opens the GUI on
  a session (it launches `instruo-app.exe` next to it).

### Editor screen

```
┌ Register a new supplier ───────────────────── [Details] [Export ▾] ┐
│ ┌─────────────────────────┐ ┌────────────────────────────────────┐ │
│ │ 1 Click in Supplier name│ │  Step 4                             │ │
│ │ 2 Type "Northwind…"     │ │  [Type "[REDACTED]" into Contact…]  │ │
│ │ 3 Click in Contact email│ │  ┌──────────────────────────────┐   │ │
│ │▶4 Type "[REDACTED]"…    │ │  │ screenshot as exported,      │   │ │
│ │ 5 Select Bank transfer  │ │  │ redactions shown, drag to    │   │ │
│ │   + Add step here       │ │  │ draw a box                   │   │ │
│ └─────────────────────────┘ │  └──────────────────────────────┘   │ │
│                             │ [Reset text] [Delete step] [Undo]   │ │
│                             └────────────────────────────────────┘ │
└────────────────────────────────────────────────────────────────────┘
```

- Left: the steps as they will appear, numbered after deletions and
  additions. Right: the selected step. Its sentence is an editable text
  box, pre-filled with the generated sentence. The screenshot shows exactly
  what will be exported (crop, highlight, blacked-out areas). Dragging on
  it draws a redaction box; clicking a box you drew removes it.
- Redactions found automatically (patterns, OCR) are shown but cannot be
  removed in version 1. Only boxes the user drew can be removed. Turning
  redaction off stays a deliberate CLI flag.
- **Details** opens the document fields: title, number, revision, author,
  Purpose, Scope, Prerequisites. Empty fields keep today's
  `[To be completed]` placeholder. The title starts as the recorded one,
  and an edited title goes through pattern redaction like the recorded one
  does.
- Details also has **"Always black out"**: a list of words or numbers
  (for example a customer name or a part-number prefix) that are replaced
  in the text and blacked out in screenshots wherever OCR finds them. These
  are plain text, not regular expressions; regexes and window or process
  exclusions stay CLI-only in version 1. *(Builder-check call: a QE needs
  to hide project-specific names without learning regex syntax.)*
- **Deleted steps stay visible**, greyed and collapsed at their position
  ("Deleted · Restore"), so a deletion can be undone after the app was
  closed. A **Reset to recording** action in the menu discards all edits,
  after a confirmation. *(Builder-check call: undo history itself is not
  saved, only the current edits.)*
- **Export** writes Word (default) or Markdown to a folder the user picks
  (default: the session folder) and offers to open the result.
- **Undo/redo** (Ctrl+Z / Ctrl+Y) covers every edit. **Reset text**
  restores a step's generated sentence. Edits save automatically; there is
  no Save button.

### Edits are a separate file

Edits are stored in `edits.json` next to `session.json`, written
atomically (write-then-rename, as `Session::save` does) after every
change. It holds:

- `format_version`.
- `steps`: the step list as shown, each entry either
  `{ "recorded": <index into session.steps> }` or an added step
  `{ "added": { "text": "...", "screenshot_from": <recorded index or null> } }`.
  Either kind can carry `"deleted": true`. Deleted entries keep their
  position so they can be restored in place. Reordering later is a matter
  of allowing a different order. No other format change is needed.
- Per recorded step: optional `text` (replacement sentence) and
  `redact_boxes` (rectangles in **screen coordinates**, the same space as
  `ElementInfo.bounds`, so they survive re-cropping and export options).
- `document`: the document fields above, including an optional title
  override.
- `redaction`: the "Always black out" terms. CLI `--redact-pattern` and
  exclusion flags **add to** these; they never remove them.

Missing or empty `edits.json` means "as recorded", so every existing
session opens and exports exactly as today.

### One pipeline for preview and export

- `instruo-core` gains `apply_edits(&Session, &Edits) -> Session` (portable,
  unit-tested). Its output is an ordinary `Session`, with two additions to
  `Step`, both `#[serde(default)]` so old files still load:
  - `text: Option<String>`: overrides the generated sentence;
  - `manual_redactions: Vec<Rect>`.

  Added steps use a new `Action::Note`, which carries no click. It renders
  as its text with no highlight, and with the borrowed screenshot if any.
- `redact::redact` treats `text` like recorded text: patterns replace
  matches. It also adds `manual_redactions` to the step's mask.
- **Masks come from the raw recording, not the edited one.** Today a
  field that received a sensitive value is blacked out in every screenshot
  of that app, and that is derived from the typing step itself. Deleting
  that step must not lift the mask from the screenshots that remain, or a
  deletion would quietly un-redact them. So screenshot masks are computed
  from the full recorded session (deleted steps included) and keyed by
  screenshot file. The edited session then picks up the mask of whichever
  file each remaining or added step shows. The text is redacted on the
  edited session. *(Builder-check call: follows from the anti-goal
  "redaction can't be skipped by accident". `apply_edits` and `redact`
  are shaped to fit this, so `redact` may take the raw session and the
  edits rather than only the edited session.)*
- The OCR cache key includes the "Always black out" terms and the
  patterns, so changing them re-scans the screenshots.
- `text::instruction` returns `text` when set. **Bold** is written as
  `**…**` in the edit box, the same convention `instruction_markdown`
  already prints, and is parsed back into `Run`s, so the Word and Markdown
  output keep bold labels.
- The document fields move into `ExportOptions` (the CLI flags keep
  working and override the file).
- `instruo export` applies `edits.json` when present (`--ignore-edits` exports
  the raw recording). So the CLI and the app always produce the same
  document.
- **OCR**: the editor scans the screenshots in the background on open
  (Windows OCR, as the export does today), showing a "checking screenshots
  for sensitive text…" state on the affected previews until done. Results
  are cached in the session folder (`ocr.json`, keyed by screenshot file)
  and reused by both preview and export, so export is fast and identical.

### Safety and failure behaviour

- If `edits.json` is unreadable or newer than supported, the editor says
  so and opens read-only. It never overwrites a file it couldn't read.
- A missing screenshot shows a placeholder, as the export already does.
- If OCR is unavailable, the editor shows a warning banner, and export
  behaves as the CLI does today: it stops unless the user explicitly
  chooses to export without scanning.

## Left to the builder

- egui widget structure, styling, fonts and icons. Keep it calm and
  readable: large hit targets and plain words, no jargon.
- The eframe rendering backend, as long as it meets the software-fallback
  constraint.
- How the GUI passes the stop hotkey and recording progress between
  threads, and how the recording indicator is drawn.
- Cache invalidation details for `ocr.json` (for example, include the
  redaction patterns and the file's size and modification time in the key).
- Tests: `apply_edits`, the edits format, redaction of edited text and the
  CLI's use of `edits.json` are unit-testable in the portable crates. The
  GUI itself gets a smoke test, not full UI automation.
