//! `instruo` – record a procedure once, export a work instruction.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use instruo_capture::{Ocr, RecordOptions, RecorderEvent, STOP_HOTKEY_LABEL};
use instruo_core::{
    Session,
    edits::{Edits, apply_edits},
    ocr_cache::{OCR_CACHE_FILE, OcrCache},
    redact::{self, Exclusions, Redacted, Redactor},
    text,
};
use instruo_export::{DocOverrides, Prepared, RenderOptions, prepare_export};

#[derive(Parser)]
#[command(
    name = "instruo",
    version,
    about = "Record a task once, get a step-by-step work instruction"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record clicks until the stop hotkey, Ctrl+C, or a limit is reached.
    Record {
        /// Title of the procedure.
        #[arg(short, long, default_value = "Untitled procedure")]
        title: String,
        /// Session directory [default: a new timestamped folder in %LOCALAPPDATA%\instruo\sessions].
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Stop after this many seconds.
        #[arg(long, value_name = "SECS")]
        duration: Option<u64>,
        /// Stop after this many mouse button presses (a double-click counts as two).
        #[arg(long, value_name = "N")]
        max_clicks: Option<usize>,
    },
    /// Export a recorded session to Word and/or Markdown.
    Export {
        /// Session directory (contains session.json).
        session: PathBuf,
        /// Output .docx path [default: procedure.docx in the session directory, if no format is given].
        #[arg(long, value_name = "FILE")]
        docx: Option<PathBuf>,
        /// Output directory for procedure.md + images.
        #[arg(long, value_name = "DIR")]
        md: Option<PathBuf>,
        #[arg(long, default_value = "")]
        doc_number: String,
        #[arg(long, default_value = "")]
        revision: String,
        #[arg(long, default_value = "")]
        author: String,
        /// Keep whole-monitor screenshots instead of cropping to the window.
        #[arg(long)]
        full_screen: bool,
        /// Export the recording as recorded: do not apply edits.json.
        #[arg(long)]
        ignore_edits: bool,
        #[command(flatten)]
        redact: RedactArgs,
    },
    /// Print the steps of a session as text.
    Show {
        session: PathBuf,
        /// Show the recording as recorded: do not apply edits.json.
        #[arg(long)]
        ignore_edits: bool,
    },
    /// Open a recording in the editor (instruo-app.exe, next to instruo.exe or one folder up).
    Edit {
        /// Session directory (contains session.json).
        session: PathBuf,
    },
}

const EDITS_HINT: &str =
    "reading edits.json (pass --ignore-edits to export the recording as recorded)";

/// Loads `edits.json`, or the as-recorded edits with `ignore`. An unreadable
/// or newer file is an error and is never replaced.
fn load_edits(session_dir: &Path, session: &Session, ignore: bool) -> Result<Edits> {
    if ignore {
        return Ok(Edits::for_session(session));
    }
    Edits::load(session_dir, session).context(EDITS_HINT)
}

/// Redaction is on by default: email addresses, payment card numbers, IBANs
/// and VAT numbers are replaced in the text and blacked out in screenshots,
/// which are scanned with on-device OCR.
#[derive(clap::Args)]
struct RedactArgs {
    /// Turn off pattern redaction (window exclusions still apply).
    #[arg(long, conflicts_with = "redact_pattern")]
    no_redact: bool,
    /// Do not scan screenshots with OCR. Only fields a sensitive value was
    /// typed into, and excluded windows, are then blacked out.
    #[arg(long)]
    no_ocr: bool,
    /// Also redact matches of this regular expression. Repeatable.
    #[arg(long, value_name = "REGEX")]
    redact_pattern: Vec<String>,
    /// Black out screenshots and text of windows whose title contains TEXT
    /// (case-insensitive). Repeatable.
    #[arg(long, value_name = "TEXT")]
    exclude_window: Vec<String>,
    /// Black out screenshots and text of windows of this process, e.g.
    /// keepass.exe. Repeatable.
    #[arg(long, value_name = "EXE")]
    exclude_process: Vec<String>,
}

impl RedactArgs {
    /// Fills the OCR cache for the screenshots of the edited session, then
    /// builds the redacted session and export options through
    /// `prepare_export`.
    fn apply(
        self,
        session_dir: &Path,
        raw: &Session,
        edits: &Edits,
        overrides: &DocOverrides,
        render: RenderOptions,
    ) -> Result<Prepared> {
        let redactor = if self.no_redact {
            Redactor::disabled()
        } else {
            Redactor::new(&self.redact_pattern)
                .context("invalid --redact-pattern")?
                .with_terms(&edits.redaction.always_black_out)
        };
        let exclusions = Exclusions {
            titles: self.exclude_window,
            processes: self.exclude_process,
        };
        let edited = apply_edits(raw, edits).context(EDITS_HINT)?;
        if edited.steps.is_empty() {
            bail!("session has no steps");
        }
        let scan = !self.no_redact && !self.no_ocr;
        let mut cache = OcrCache::default();
        let mut before = 0;
        if scan {
            cache = OcrCache::load(session_dir);
            fill_ocr_cache(session_dir, &edited, &mut cache)?;
            before = mask_count(
                &redact::redact_edited(raw, edits, &redactor, &exclusions).context(EDITS_HINT)?,
            );
        } else if self.no_ocr && !self.no_redact {
            eprintln!(
                "note: --no-ocr: other text visible in screenshots is not redacted; \
                 review the images before sharing."
            );
        }
        let prepared = prepare_export(
            session_dir,
            raw,
            edits,
            &redactor,
            &exclusions,
            &cache,
            overrides,
            render,
        )
        .context(EDITS_HINT)?;
        if scan {
            if !prepared.unscanned.is_empty() {
                bail!(
                    "internal error: screenshots left unscanned: {}",
                    prepared.unscanned.join(", ")
                );
            }
            let found = mask_count(&prepared.redacted).saturating_sub(before);
            eprintln!("Blacked out {found} pieces of sensitive text in screenshots.");
        }
        Ok(prepared)
    }
}

/// Rectangles to black out, summed over all steps.
fn mask_count(redacted: &Redacted) -> usize {
    (0..redacted.session().steps.len())
        .filter_map(|i| redacted.mask(i))
        .map(|m| m.rects.len())
        .sum()
}

/// Scans the screenshots of `session` that have no valid cache entry with
/// on-device OCR and saves the cache. Any OCR failure stops the export: an
/// unscanned image must not be written as if it had been redacted. OCR is
/// only started when something needs scanning.
fn fill_ocr_cache(session_dir: &Path, session: &Session, cache: &mut OcrCache) -> Result<()> {
    const HINT: &str = "pass --no-ocr to export without scanning screenshots";
    let files: Vec<String> = session
        .steps
        .iter()
        .filter_map(|s| s.screenshot.as_ref())
        .map(|s| s.file.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let todo = cache.missing(session_dir, &files);
    if todo.is_empty() {
        return Ok(());
    }
    let ocr = Ocr::new().context(HINT)?;
    eprintln!("Scanning {} screenshots for sensitive text...", todo.len());
    for file in &todo {
        let lines = ocr.read_file(&session_dir.join(file)).context(HINT)?;
        cache.insert(session_dir, file, lines)?;
    }
    // The cache is derived data: failing to save only means a re-scan later.
    if let Err(e) = cache.save(session_dir) {
        eprintln!("warning: could not save {OCR_CACHE_FILE}: {e}");
    }
    Ok(())
}

fn main() -> Result<()> {
    // Before anything touches windows or monitors (see instruo_capture docs).
    if let Err(e) = instruo_capture::enable_dpi_awareness() {
        eprintln!("warning: {e:#}");
    }

    match Cli::parse().command {
        Command::Record {
            title,
            out,
            duration,
            max_clicks,
        } => record(title, out, duration.map(Duration::from_secs), max_clicks),
        Command::Export {
            session,
            docx,
            md,
            doc_number,
            revision,
            author,
            full_screen,
            ignore_edits,
            redact,
        } => {
            let overrides = DocOverrides {
                doc_number,
                revision,
                author,
            };
            let render = RenderOptions {
                crop_to_window: !full_screen,
                ..Default::default()
            };
            export(&session, docx, md, ignore_edits, redact, overrides, render)
        }
        Command::Show {
            session,
            ignore_edits,
        } => show(&session, ignore_edits),
        Command::Edit { session } => edit(&session),
    }
}

fn default_session_dir() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set; pass --out")?;
    // Local time keeps folder names meaningful to the user.
    let stamp = instruo_core::local_stamp_now();
    Ok(PathBuf::from(base)
        .join("instruo")
        .join("sessions")
        .join(stamp))
}

fn record(
    title: String,
    out: Option<PathBuf>,
    duration: Option<Duration>,
    max_clicks: Option<usize>,
) -> Result<()> {
    let session_dir = match out {
        Some(p) => p,
        None => default_session_dir()?,
    };
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        ctrlc::set_handler(move || stop.store(true, Ordering::Relaxed))
            .context("installing Ctrl+C handler")?;
    }

    let opts = RecordOptions {
        session_dir: session_dir.clone(),
        title,
        duration,
        max_clicks,
        ignore_process: None,
    };
    let mut n = 0usize;
    let session = instruo_capture::record(opts, stop, |ev| match ev {
        RecorderEvent::Started { stop_hotkey } => {
            eprintln!("Recording to {}", session_dir.display());
            if stop_hotkey {
                eprintln!(
                    "Perform the task now. Press {STOP_HOTKEY_LABEL} or Ctrl+C here to stop."
                );
            } else {
                eprintln!(
                    "{STOP_HOTKEY_LABEL} is taken by another app; press Ctrl+C here to stop."
                );
            }
        }
        RecorderEvent::Step(step) => {
            n += 1;
            eprintln!("  {n:>3}. {}", text::instruction_markdown(step));
        }
        RecorderEvent::Warning(w) => eprintln!("warning: {w}"),
        RecorderEvent::Trace(t) => eprintln!("trace: {t}"),
    })?;

    eprintln!("\nSaved {} steps.", session.steps.len());
    eprintln!(
        "Export with:\n  instruo export \"{}\"",
        session_dir.display()
    );
    Ok(())
}

fn export(
    session_dir: &Path,
    docx: Option<PathBuf>,
    md: Option<PathBuf>,
    ignore_edits: bool,
    redact: RedactArgs,
    overrides: DocOverrides,
    render: RenderOptions,
) -> Result<()> {
    let raw = Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
    let edits = load_edits(session_dir, &raw, ignore_edits)?;
    let Prepared {
        redacted: session,
        options: opts,
        ..
    } = redact.apply(session_dir, &raw, &edits, &overrides, render)?;
    for path in instruo_export::missing_screenshots(session_dir, session.session()) {
        eprintln!(
            "warning: missing screenshot {}; that step is exported without an image",
            path.display()
        );
    }
    let docx = match (&docx, &md) {
        (None, None) => Some(session_dir.join("procedure.docx")),
        _ => docx,
    };
    if let Some(path) = docx {
        instruo_export::write_docx(session_dir, &session, &opts, &path)?;
        println!("{}", path.display());
    }
    if let Some(dir) = md {
        instruo_export::write_markdown(session_dir, &session, &opts, &dir)?;
        println!("{}", dir.join("procedure.md").display());
    }
    Ok(())
}

/// Starts the editor on `session_dir` and returns without waiting for it.
fn edit(session_dir: &Path) -> Result<()> {
    Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
    let exe = std::env::current_exe().context("locating instruo.exe")?;
    let Some(app) = find_app(&exe) else {
        bail!("instruo-app.exe was not found next to instruo.exe or in its parent folder");
    };
    std::process::Command::new(&app)
        .arg(session_dir)
        .spawn()
        .with_context(|| format!("starting {}", app.display()))?;
    Ok(())
}

/// Finds `instruo-app.exe` for the `instruo.exe` at `exe`: next to it, or in
/// the parent folder (the release zip keeps `instruo.exe` in `cli\`).
fn find_app(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?;
    [Some(folder), folder.parent()]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("instruo-app.exe"))
        .find(|app| app.is_file())
}

fn show(session_dir: &Path, ignore_edits: bool) -> Result<()> {
    let raw = Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
    let edits = load_edits(session_dir, &raw, ignore_edits)?;
    let session = apply_edits(&raw, &edits).context(EDITS_HINT)?;
    println!("{}\n", session.title);
    for (i, step) in session.steps.iter().enumerate() {
        println!(
            "{:>3}. {}   [{}]",
            i + 1,
            text::instruction_markdown(step),
            step.window.title
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A fresh folder with an `instruo.exe` (an empty file) in `cli\`.
    fn layout(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("instruo-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("cli")).unwrap();
        let exe = dir.join("cli").join("instruo.exe");
        fs::write(&exe, b"").unwrap();
        (dir, exe)
    }

    #[test]
    fn find_app_in_parent_folder() {
        let (dir, exe) = layout("find-parent");
        fs::write(dir.join("instruo-app.exe"), b"").unwrap();
        assert_eq!(find_app(&exe), Some(dir.join("instruo-app.exe")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn find_app_next_to_exe() {
        let (dir, exe) = layout("find-next");
        fs::write(dir.join("instruo-app.exe"), b"").unwrap();
        let next_to = dir.join("cli").join("instruo-app.exe");
        fs::write(&next_to, b"").unwrap();
        assert_eq!(find_app(&exe), Some(next_to));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn find_app_none() {
        let (dir, exe) = layout("find-none");
        assert_eq!(find_app(&exe), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
