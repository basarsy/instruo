//! `sop` – record a procedure once, export a work instruction.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use sop_capture::{RecordOptions, RecorderEvent, STOP_HOTKEY_LABEL};
use sop_core::{
    Session,
    redact::{self, Exclusions, Redacted, Redactor},
    text,
};
use sop_export::{ExportOptions, RenderOptions};

#[derive(Parser)]
#[command(
    name = "sop",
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
        /// Session directory [default: a new timestamped folder in %LOCALAPPDATA%\sop-recorder\sessions].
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
        #[command(flatten)]
        redact: RedactArgs,
    },
    /// Print the steps of a session as text.
    Show { session: PathBuf },
}

/// Redaction is on by default: email addresses, payment card numbers and
/// IBANs are replaced in the text, and fields they were typed into are
/// blacked out in screenshots.
#[derive(clap::Args)]
struct RedactArgs {
    /// Turn off pattern redaction (window exclusions still apply).
    #[arg(long, conflicts_with = "redact_pattern")]
    no_redact: bool,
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
    fn apply(self, session: &Session) -> Result<Redacted> {
        let redactor = if self.no_redact {
            Redactor::disabled()
        } else {
            Redactor::new(&self.redact_pattern).context("invalid --redact-pattern")?
        };
        let exclusions = Exclusions {
            titles: self.exclude_window,
            processes: self.exclude_process,
        };
        Ok(redact::redact(session, &redactor, &exclusions))
    }
}

fn main() -> Result<()> {
    // Before anything touches windows or monitors (see sop_capture docs).
    if let Err(e) = sop_capture::enable_dpi_awareness() {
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
            };
            export(&session, docx, md, redact, &opts)
        }
        Command::Show { session } => show(&session),
    }
}

fn default_session_dir() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set; pass --out")?;
    // Local time keeps folder names meaningful to the user.
    let stamp = sop_core::local_stamp_now();
    Ok(PathBuf::from(base)
        .join("sop-recorder")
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
    let session = sop_capture::record(opts, stop, |ev| match ev {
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
    })?;

    eprintln!("\nSaved {} steps.", session.steps.len());
    eprintln!("Export with:\n  sop export \"{}\"", session_dir.display());
    Ok(())
}

fn export(
    session_dir: &Path,
    docx: Option<PathBuf>,
    md: Option<PathBuf>,
    redact: RedactArgs,
    opts: &ExportOptions,
) -> Result<()> {
    let session = Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
    if session.steps.is_empty() {
        bail!("session has no steps");
    }
    let session = redact.apply(&session)?;
    eprintln!(
        "note: other text visible in screenshots is not detected yet; review the images before sharing."
    );
    let docx = match (&docx, &md) {
        (None, None) => Some(session_dir.join("procedure.docx")),
        _ => docx,
    };
    if let Some(path) = docx {
        sop_export::write_docx(session_dir, &session, opts, &path)?;
        println!("{}", path.display());
    }
    if let Some(dir) = md {
        sop_export::write_markdown(session_dir, &session, opts, &dir)?;
        println!("{}", dir.join("procedure.md").display());
    }
    Ok(())
}

fn show(session_dir: &Path) -> Result<()> {
    let session = Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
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
