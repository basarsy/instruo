//! Word export laid out as a controlled work instruction: document-control
//! block, purpose/scope placeholders, numbered procedure with screenshots,
//! revision history.

use std::{fs::File, path::Path};

use anyhow::{Context, Result};
use docx_rs::{Docx, Paragraph, Pic, Run, Style, StyleType, Table, TableCell, TableRow};
use instruo_core::{Session, redact::Redacted, text};

use crate::{
    ExportOptions,
    render::{encode_png, render_step},
};

/// EMU per pixel at 96 DPI.
const EMU_PER_PX: u64 = 9525;
/// Max image box: 6.2" x 7.5" (fits A4 and Letter with ~1" margins).
const MAX_W_EMU: u64 = 5_669_280;
const MAX_H_EMU: u64 = 6_858_000;

const PLACEHOLDER: &str = "[To be completed]";
const GREY: &str = "7F7F7F";

/// Writes a Word document. Steps whose screenshot file is missing are
/// written without an image; use [`crate::missing_screenshots`] to report them.
pub fn write_docx(
    session_dir: &Path,
    redacted: &Redacted,
    meta: &ExportOptions,
    out: &Path,
) -> Result<()> {
    let session = redacted.session();
    let mut doc = with_styles(Docx::new());

    doc = doc.add_paragraph(para("Title").add_run(Run::new().add_text(&session.title)));
    doc = doc.add_table(control_table(session, meta));

    let details = [
        ("Purpose", &meta.purpose),
        ("Scope", &meta.scope),
        ("Prerequisites", &meta.prerequisites),
    ];
    for (n, (heading, body)) in details.into_iter().enumerate() {
        doc = doc.add_paragraph(heading1(&format!("{}. {heading}", n + 1)));
        if body.trim().is_empty() {
            doc = doc.add_paragraph(placeholder());
        } else {
            for line in body.lines() {
                doc = doc.add_paragraph(Paragraph::new().add_run(Run::new().add_text(line)));
            }
        }
    }

    doc = doc.add_paragraph(heading1("4. Procedure"));
    let mut prev = None;
    for (i, step) in session.steps.iter().enumerate() {
        if text::window_changed(prev, step) && !step.window.title.is_empty() {
            doc = doc.add_paragraph(context_line(&step.window.title, &step.window.process));
        }

        let mut p = para("Heading2").add_run(Run::new().add_text(format!("Step {}", i + 1)));
        p = p.keep_next(true);
        doc = doc.add_paragraph(p);

        let mut p = Paragraph::new().keep_next(step.screenshot.is_some());
        for r in text::instruction(step) {
            let mut run = Run::new().add_text(r.text);
            if r.strong {
                run = run.bold();
            }
            p = p.add_run(run);
        }
        doc = doc.add_paragraph(p);

        let mask = redacted.mask(i).context("redaction mask missing")?;
        if let Some(img) = render_step(session_dir, step, mask, meta.render)? {
            let (w, h) = fit(img.width(), img.height());
            let pic = Pic::new(&encode_png(&img)?).size(w, h);
            doc = doc.add_paragraph(Paragraph::new().add_run(Run::new().add_image(pic)));
        }
        prev = Some(step);
    }

    doc = doc
        .add_paragraph(heading1("5. Revision history"))
        .add_table(revision_table(session, meta));

    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let file = File::create(out).with_context(|| format!("creating {}", out.display()))?;
    doc.build().pack(file).context("writing DOCX")?;
    Ok(())
}

fn fit(w_px: u32, h_px: u32) -> (u32, u32) {
    let (w, h) = (u64::from(w_px) * EMU_PER_PX, u64::from(h_px) * EMU_PER_PX);
    // Scale = min(1, MAX_W/w, MAX_H/h), computed in integers.
    let (w2, h2) = if w * MAX_H_EMU > h * MAX_W_EMU {
        if w > MAX_W_EMU {
            (MAX_W_EMU, h * MAX_W_EMU / w)
        } else {
            (w, h)
        }
    } else if h > MAX_H_EMU {
        (w * MAX_H_EMU / h, MAX_H_EMU)
    } else {
        (w, h)
    };
    (w2 as u32, h2 as u32)
}

fn with_styles(doc: Docx) -> Docx {
    doc.add_style(
        Style::new("Title", StyleType::Paragraph)
            .name("Title")
            .size(40)
            .bold(),
    )
    .add_style(
        Style::new("Heading1", StyleType::Paragraph)
            .name("Heading 1")
            .size(30)
            .bold()
            .color("1F3864")
            .outline_lvl(0),
    )
    .add_style(
        Style::new("Heading2", StyleType::Paragraph)
            .name("Heading 2")
            .size(24)
            .bold()
            .color("2F5496")
            .outline_lvl(1),
    )
}

fn para(style: &str) -> Paragraph {
    Paragraph::new().style(style)
}

fn heading1(t: &str) -> Paragraph {
    para("Heading1").add_run(Run::new().add_text(t))
}

fn placeholder() -> Paragraph {
    Paragraph::new().add_run(Run::new().add_text(PLACEHOLDER).italic().color(GREY))
}

fn context_line(window: &str, process: &str) -> Paragraph {
    let mut p = Paragraph::new()
        .add_run(Run::new().add_text("In the ").italic().color(GREY))
        .add_run(Run::new().add_text(window).italic().bold().color(GREY))
        .add_run(Run::new().add_text(" window").italic().color(GREY));
    if !process.is_empty() {
        p = p.add_run(
            Run::new()
                .add_text(format!(" ({process})"))
                .italic()
                .color(GREY),
        );
    }
    p.add_run(Run::new().add_text(":").italic().color(GREY))
}

fn cell(t: &str, bold: bool) -> TableCell {
    let mut run = Run::new().add_text(t);
    if bold {
        run = run.bold();
    }
    TableCell::new().add_paragraph(Paragraph::new().add_run(run))
}

fn row(label: &str, value: &str) -> TableRow {
    let value = if value.is_empty() { PLACEHOLDER } else { value };
    TableRow::new(vec![cell(label, true), cell(value, false)])
}

fn control_table(session: &Session, meta: &ExportOptions) -> Table {
    let recorded = session.recorded_date();
    Table::new(vec![
        row("Document no.", &meta.doc_number),
        row("Revision", &meta.revision),
        row("Author", &meta.author),
        row("Reviewer", ""),
        row("Approver", ""),
        row("Effective date", ""),
        row("Recorded on", &recorded),
    ])
    .set_grid(vec![2600, 6400])
}

fn revision_table(session: &Session, meta: &ExportOptions) -> Table {
    let date = session.recorded_date();
    let rev = if meta.revision.is_empty() {
        "A"
    } else {
        meta.revision.as_str()
    };
    Table::new(vec![
        TableRow::new(vec![
            cell("Rev.", true),
            cell("Date", true),
            cell("Description", true),
            cell("Author", true),
        ]),
        TableRow::new(vec![
            cell(rev, false),
            cell(&date, false),
            cell("Initial version (recorded with Instruo)", false),
            cell(
                if meta.author.is_empty() {
                    PLACEHOLDER
                } else {
                    &meta.author
                },
                false,
            ),
        ]),
    ])
    .set_grid(vec![1000, 1600, 4600, 1800])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_small_images() {
        assert_eq!(fit(100, 50), (100 * 9525, 50 * 9525));
    }

    #[test]
    fn fit_limits_width_and_keeps_ratio() {
        let (w, h) = fit(1600, 900);
        assert_eq!(w as u64, MAX_W_EMU);
        let ratio = w as f64 / h as f64;
        assert!((ratio - 1600.0 / 900.0).abs() < 0.01);
    }

    #[test]
    fn fit_limits_height_for_tall_images() {
        let (w, h) = fit(400, 2000);
        assert_eq!(h as u64, MAX_H_EMU);
        assert!(w as u64 <= MAX_W_EMU);
    }
}
