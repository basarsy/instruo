//! `instruo` – record a procedure once, export a work instruction.

use std::{
    collections::BTreeMap,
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
    Point, Rect, Session,
    edits::{Edits, apply_edits},
    redact::{self, Exclusions, Redacted, Redactor},
    text,
};
use instruo_export::{ExportOptions, RenderOptions};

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

/// Redaction is on by default: email addresses, payment card numbers and
/// IBANs are replaced in the text and blacked out in screenshots, which are
/// scanned with on-device OCR.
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
    /// Redacts the recording with `edits` applied. Returns the redactor too,
    /// so the document fields can go through it.
    fn apply(
        self,
        session_dir: &Path,
        raw: &Session,
        edits: &Edits,
    ) -> Result<(Redacted, Redactor)> {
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
        let mut redacted =
            redact::redact_edited(raw, edits, &redactor, &exclusions).context(EDITS_HINT)?;
        if redacted.session().steps.is_empty() {
            bail!("session has no steps");
        }
        if self.no_redact {
            return Ok((redacted, redactor));
        }
        if self.no_ocr {
            eprintln!(
                "note: --no-ocr: other text visible in screenshots is not redacted; \
                 review the images before sharing."
            );
            return Ok((redacted, redactor));
        }
        // The edited session's files are exactly what the export renders.
        let edited = redacted.session().clone();
        mask_screenshot_text(session_dir, &edited, &redactor, &mut redacted)?;
        Ok((redacted, redactor))
    }
}

/// Scans every screenshot with on-device OCR and blacks out sensitive
/// text. Any OCR failure stops the export: an unscanned image must not be
/// written as if it had been redacted.
fn mask_screenshot_text(
    session_dir: &Path,
    session: &Session,
    redactor: &Redactor,
    redacted: &mut Redacted,
) -> Result<()> {
    const HINT: &str = "pass --no-ocr to export without scanning screenshots";
    let shots: BTreeMap<&str, Point> = session
        .steps
        .iter()
        .filter_map(|s| s.screenshot.as_ref())
        .map(|s| (s.file.as_str(), s.origin))
        .collect();
    if shots.is_empty() {
        return Ok(());
    }
    let ocr = Ocr::new().context(HINT)?;
    eprintln!("Scanning {} screenshots for sensitive text...", shots.len());
    let mut found = 0;
    for (file, origin) in shots {
        let path = session_dir.join(file);
        if !path.exists() {
            continue; // exported without an image
        }
        let lines = ocr.read_file(&path).context(HINT)?;
        let rects: Vec<Rect> = redactor
            .sensitive_words(&lines)
            .into_iter()
            .map(|r| Rect {
                left: r.left + origin.x,
                top: r.top + origin.y,
                right: r.right + origin.x,
                bottom: r.bottom + origin.y,
            })
            .collect();
        found += rects.len();
        redacted.add_rects(file, &rects);
    }
    eprintln!("Blacked out {found} pieces of sensitive text in screenshots.");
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
            let opts = ExportOptions {
                doc_number,
                revision,
                author,
                render: RenderOptions {
                    crop_to_window: !full_screen,
                    ..Default::default()
                },
                ..Default::default()
            };
            export(&session, docx, md, ignore_edits, redact, opts)
        }
        Command::Show {
            session,
            ignore_edits,
        } => show(&session, ignore_edits),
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
    mut opts: ExportOptions,
) -> Result<()> {
    let raw = Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
    let edits = load_edits(session_dir, &raw, ignore_edits)?;
    let (session, redactor) = redact.apply(session_dir, &raw, &edits)?;
    for path in instruo_export::missing_screenshots(session_dir, session.session()) {
        eprintln!(
            "warning: missing screenshot {}; that step is exported without an image",
            path.display()
        );
    }
    // A flag overrides the file's value when given. The exporters do not
    // redact these fields, so they all go through the redactor here.
    let doc = &edits.document;
    let pick =
        |flag: &str, file: &str| redactor.redact_text(if flag.is_empty() { file } else { flag });
    opts.doc_number = pick(&opts.doc_number, &doc.doc_number);
    opts.revision = pick(&opts.revision, &doc.revision);
    opts.author = pick(&opts.author, &doc.author);
    opts.purpose = redactor.redact_text(&doc.purpose);
    opts.scope = redactor.redact_text(&doc.scope);
    opts.prerequisites = redactor.redact_text(&doc.prerequisites);
    let opts = &opts;
    let docx = match (&docx, &md) {
        (None, None) => Some(session_dir.join("procedure.docx")),
        _ => docx,
    };
    if let Some(path) = docx {
        instruo_export::write_docx(session_dir, &session, opts, &path)?;
        println!("{}", path.display());
    }
    if let Some(dir) = md {
        instruo_export::write_markdown(session_dir, &session, opts, &dir)?;
        println!("{}", dir.join("procedure.md").display());
    }
    Ok(())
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
