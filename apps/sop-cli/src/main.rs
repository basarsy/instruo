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
use sop_core::{Session, text};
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
        /// Session directory [default: %LOCALAPPDATA%\sop-recorder\sessions\<timestamp>].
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
        /// Output .docx path [default: <session>/procedure.docx when no format is given].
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
    },
    /// Print the steps of a session as text.
    Show { session: PathBuf },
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
            export(&session, docx, md, &opts)
        }
        Command::Show { session } => show(&session),
    }
}

fn default_session_dir() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set; pass --out")?;
    // Local time keeps folder names meaningful to the user.
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f").to_string();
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
    opts: &ExportOptions,
) -> Result<()> {
    let session = Session::load(session_dir)
        .with_context(|| format!("loading session from {}", session_dir.display()))?;
    if session.steps.is_empty() {
        bail!("session has no steps");
    }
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
