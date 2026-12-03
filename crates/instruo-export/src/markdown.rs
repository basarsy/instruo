//! Markdown export: `<out_dir>/procedure.md` plus `<out_dir>/images/`.

use std::{fmt::Write as _, fs, path::Path};

use anyhow::{Context, Result};
use instruo_core::{
    redact::Redacted,
    text::{self, escape_md},
};

use crate::{ExportOptions, render::render_step};

/// Writes `procedure.md` and its images. Steps whose screenshot file is
/// missing are written without an image; use [`crate::missing_screenshots`]
/// to report them.
pub fn write_markdown(
    session_dir: &Path,
    redacted: &Redacted,
    meta: &ExportOptions,
    out_dir: &Path,
) -> Result<()> {
    let session = redacted.session();
    let images = out_dir.join("images");
    fs::create_dir_all(&images).with_context(|| format!("creating {}", images.display()))?;

    let mut md = String::new();
    writeln!(md, "# {}\n", escape_md(&session.title))?;
    writeln!(md, "| | |\n|---|---|")?;
    for (k, v) in [
        ("Document no.", meta.doc_number.as_str()),
        ("Revision", meta.revision.as_str()),
        ("Author", meta.author.as_str()),
    ] {
        writeln!(
            md,
            "| **{k}** | {} |",
            if v.is_empty() {
                "—".to_string()
            } else {
                escape_md(v)
            }
        )?;
    }
    writeln!(md, "| **Recorded on** | {} |\n", session.recorded_date())?;
    for (heading, body) in [
        ("Purpose", &meta.purpose),
        ("Scope", &meta.scope),
        ("Prerequisites", &meta.prerequisites),
    ] {
        if body.trim().is_empty() {
            continue;
        }
        writeln!(md, "## {heading}\n")?;
        // Each line is its own paragraph, as in the Word export; a single
        // newline would join them in Markdown viewers.
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            writeln!(md, "{}\n", escape_md(line))?;
        }
    }
    writeln!(md, "## Procedure\n")?;

    let mut prev = None;
    for (i, step) in session.steps.iter().enumerate() {
        let n = i + 1;
        if text::window_changed(prev, step) && !step.window.title.is_empty() {
            writeln!(
                md,
                "_In the **{}** window:_\n",
                escape_md(&step.window.title)
            )?;
        }
        writeln!(md, "{n}. {}\n", text::instruction_markdown(step))?;
        let mask = redacted.mask(i).context("redaction mask missing")?;
        if let Some(img) = render_step(session_dir, step, mask, meta.render)? {
            let name = format!("step-{n:03}.png");
            img.save(images.join(&name))
                .with_context(|| format!("writing {name}"))?;
            writeln!(md, "   ![Step {n}](images/{name})\n")?;
        }
        prev = Some(step);
    }

    let path = out_dir.join("procedure.md");
    fs::write(&path, md).with_context(|| format!("writing {}", path.display()))
}
