//! Exports the edited recording exactly the way `instruo export` does with
//! no flags: the same `prepare_export` path, the same redaction defaults.
//! It never runs OCR; the caller passes the OCR results it has.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use instruo_core::{
    ocr_cache::OcrCache,
    redact::{Exclusions, Redactor},
};
use instruo_export::{DocOverrides, RenderOptions, prepare_export, write_docx, write_markdown};

use crate::doc::{CHANGED_ELSEWHERE, Doc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Word,
    Markdown,
}

/// Some screenshots have no OCR result, and exporting them anyway was not
/// allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unscanned(pub Vec<String>);

impl fmt::Display for Unscanned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Some screenshots have not been checked for sensitive text yet.")
    }
}

impl std::error::Error for Unscanned {}

/// Writes the edited recording as Word to `out` (a file) or as Markdown
/// into a new folder `procedure` (or `procedure (2)`, …) inside `out` (a
/// folder), and returns the written file. Fails with
/// [`Unscanned`] when screenshots have no OCR result in `ocr` and
/// `allow_unscanned` is false.
pub fn export_edited(
    session_dir: &Path,
    doc: &Doc,
    ocr: &OcrCache,
    format: ExportFormat,
    out: &Path,
    allow_unscanned: bool,
) -> anyhow::Result<PathBuf> {
    // Like the CLI, which stops on an edits.json it can't read: a read-only
    // Doc holds the recording as recorded, without the user's boxes and
    // terms, so exporting it would black out less than they asked for.
    // A Doc whose edits.json was changed in another window holds edits that
    // are no longer on disk.
    if let Some(reason) = &doc.read_only {
        if reason == CHANGED_ELSEWHERE {
            anyhow::bail!("{reason}");
        }
        anyhow::bail!(
            "This recording's edits.json could not be read, so it can't be exported: {reason}"
        );
    }
    let edits = &doc.edits;
    let redactor = Redactor::new(&[])?.with_terms(&edits.redaction.always_black_out);
    let prepared = prepare_export(
        session_dir,
        &doc.raw,
        edits,
        &redactor,
        &Exclusions::default(),
        ocr,
        &DocOverrides::default(),
        RenderOptions::default(),
    )?;
    // The CLI stops here too ("session has no steps").
    if prepared.redacted.session().steps.is_empty() {
        anyhow::bail!("There are no steps to export.");
    }
    if !prepared.unscanned.is_empty() && !allow_unscanned {
        return Err(Unscanned(prepared.unscanned).into());
    }
    match format {
        ExportFormat::Word => {
            write_docx(session_dir, &prepared.redacted, &prepared.options, out)?;
            Ok(out.to_path_buf())
        }
        ExportFormat::Markdown => {
            // Its own folder, so picking the recording's folder (where the
            // dialog starts) never mixes the export with the recording.
            let folder = new_procedure_folder(out);
            check_outside_recording(&folder)?;
            write_markdown(session_dir, &prepared.redacted, &prepared.options, &folder)?;
            Ok(folder.join("procedure.md"))
        }
    }
}

/// A folder named `procedure` in `picked` that does not exist yet:
/// `procedure`, else `procedure (2)`, `procedure (3)`, …
fn new_procedure_folder(picked: &Path) -> PathBuf {
    let mut n = 1;
    loop {
        let name = if n == 1 {
            "procedure".to_string()
        } else {
            format!("procedure ({n})")
        };
        let folder = picked.join(name);
        if !folder.exists() {
            return folder;
        }
        n += 1;
    }
}

/// Fails when `folder` holds a recording (`session.json`): the exported
/// files must not end up next to the unredacted screenshots and data.
fn check_outside_recording(folder: &Path) -> anyhow::Result<()> {
    if folder.join("session.json").exists() {
        anyhow::bail!("Choose a folder outside the recording for the export.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use instruo_core::{
        Action, MouseButton, Point, Rect, Screenshot, Session, Step, Timestamp, WindowInfo,
        edits::DocumentInfo, redact::OcrWord,
    };
    use std::fs;

    fn step(file: &str) -> Step {
        Step {
            at_ms: 0,
            action: Action::Click {
                button: MouseButton::Left,
            },
            point: None,
            element: None,
            window: WindowInfo::default(),
            screenshot: Some(Screenshot {
                file: file.into(),
                origin: Point { x: 100, y: 200 },
                width: 4,
                height: 4,
            }),
            text: None,
            manual_redactions: Vec::new(),
        }
    }

    /// Two steps with their own white PNGs (the fixture of `prepare.rs`),
    /// saved as a recording.
    fn setup(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("instruo-app-export-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("shots")).unwrap();
        for f in ["shots/0001.png", "shots/0002.png"] {
            image::RgbImage::from_pixel(4, 4, image::Rgb([255, 255, 255]))
                .save(dir.join(f))
                .unwrap();
        }
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        s.steps = vec![step("shots/0001.png"), step("shots/0002.png")];
        s.save(&dir).unwrap();
        dir
    }

    fn word(text: &str, left: i32) -> OcrWord {
        OcrWord {
            text: text.into(),
            bounds: Rect {
                left,
                top: 1,
                right: left + 2,
                bottom: 3,
            },
        }
    }

    fn listing(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                out.extend(listing(&path));
            } else {
                let rel = path.strip_prefix(dir).unwrap().to_path_buf();
                out.push((rel, fs::read(&path).unwrap()));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn export_matches_cli_pipeline() {
        let dir = setup("cli");
        let mut doc = Doc::open(&dir).unwrap();
        let info = DocumentInfo {
            title: Some("Add Northwind as a supplier".into()),
            purpose: "Register Northwind in the system.".into(),
            author: "J. Doe".into(),
            ..DocumentInfo::default()
        };
        assert!(doc.set_details(info, vec!["northwind".into()]));
        assert!(doc.set_text(0, Some("Open **Northwind** details.".into())));
        let mut ocr = OcrCache::default();
        ocr.insert(&dir, "shots/0001.png", vec![vec![word("Northwind", 0)]])
            .unwrap();
        ocr.insert(&dir, "shots/0002.png", vec![vec![word("plain", 0)]])
            .unwrap();

        let app_out = dir.join("app-md");
        let written =
            export_edited(&dir, &doc, &ocr, ExportFormat::Markdown, &app_out, false).unwrap();
        let app_out = app_out.join("procedure");
        assert_eq!(written, app_out.join("procedure.md"));

        // The CLI's path with no flags, called directly.
        let raw = Session::load(&dir).unwrap();
        let edits = instruo_core::edits::Edits::load(&dir, &raw).unwrap();
        let redactor = Redactor::new(&[])
            .unwrap()
            .with_terms(&edits.redaction.always_black_out);
        let prepared = prepare_export(
            &dir,
            &raw,
            &edits,
            &redactor,
            &Exclusions::default(),
            &ocr,
            &DocOverrides::default(),
            RenderOptions::default(),
        )
        .unwrap();
        let cli_out = dir.join("cli-md");
        write_markdown(&dir, &prepared.redacted, &prepared.options, &cli_out).unwrap();

        let app = listing(&app_out);
        assert_eq!(app, listing(&cli_out));
        let md = String::from_utf8(fs::read(&written).unwrap()).unwrap();
        assert!(!md.to_lowercase().contains("northwind"), "{md}");
        assert!(md.contains("J. Doe"), "{md}");
        // The term is blacked out in the first screenshot only.
        let mask = prepared.redacted.mask(0).unwrap();
        assert!(!mask.rects.is_empty());
        assert!(prepared.redacted.mask(1).unwrap().rects.is_empty());
        assert!(
            app.len() >= 3,
            "{:?}",
            app.iter().map(|f| &f.0).collect::<Vec<_>>()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn markdown_goes_into_a_new_procedure_folder() {
        let dir = setup("mdfolder");
        let doc = Doc::open(&dir).unwrap();
        let ocr = OcrCache::default();
        // The recording's own folder, as the dialog suggests it.
        let first = export_edited(&dir, &doc, &ocr, ExportFormat::Markdown, &dir, true).unwrap();
        assert_eq!(first, dir.join("procedure").join("procedure.md"));
        assert!(dir.join("procedure").join("images").is_dir());
        assert!(!dir.join("procedure.md").exists());
        assert!(!dir.join("images").exists());
        let second = export_edited(&dir, &doc, &ocr, ExportFormat::Markdown, &dir, true).unwrap();
        assert_eq!(second, dir.join("procedure (2)").join("procedure.md"));
        let third = export_edited(&dir, &doc, &ocr, ExportFormat::Markdown, &dir, true).unwrap();
        assert_eq!(third, dir.join("procedure (3)").join("procedure.md"));
        assert!(first.exists() && second.exists() && third.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn markdown_is_never_written_into_a_recording() {
        let dir = setup("mdrecording");
        let err = check_outside_recording(&dir).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Choose a folder outside the recording for the export."
        );
        assert!(check_outside_recording(&dir.join("shots")).is_ok());
        assert!(check_outside_recording(&dir.join("procedure")).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_refuses_unscanned_without_permission() {
        let dir = setup("unscanned");
        let doc = Doc::open(&dir).unwrap();
        let mut ocr = OcrCache::default();
        ocr.insert(&dir, "shots/0001.png", vec![]).unwrap();
        let out = dir.join("out.docx");
        let err = export_edited(&dir, &doc, &ocr, ExportFormat::Word, &out, false).unwrap_err();
        assert!(err.to_string().contains("have not been checked"), "{err}");
        assert_eq!(
            err.downcast_ref::<Unscanned>(),
            Some(&Unscanned(vec!["shots/0002.png".into()]))
        );
        assert!(!out.exists());
        let written = export_edited(&dir, &doc, &ocr, ExportFormat::Word, &out, true).unwrap();
        assert_eq!(written, out);
        assert!(fs::metadata(&out).unwrap().len() > 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_refuses_when_every_step_is_deleted() {
        let dir = setup("nosteps");
        let mut doc = Doc::open(&dir).unwrap();
        assert!(doc.delete(0) && doc.delete(1));
        let ocr = OcrCache::default();
        let docx = dir.join("out.docx");
        let err = export_edited(&dir, &doc, &ocr, ExportFormat::Word, &docx, true).unwrap_err();
        assert_eq!(err.to_string(), "There are no steps to export.");
        assert!(!docx.exists());
        let md = dir.join("out-md");
        let err = export_edited(&dir, &doc, &ocr, ExportFormat::Markdown, &md, true).unwrap_err();
        assert_eq!(err.to_string(), "There are no steps to export.");
        assert!(!md.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_refuses_a_read_only_doc() {
        let dir = setup("readonly");
        fs::write(dir.join(instruo_core::edits::EDITS_FILE), "{").unwrap();
        let doc = Doc::open(&dir).unwrap();
        let out = dir.join("out.docx");
        let err = export_edited(
            &dir,
            &doc,
            &OcrCache::default(),
            ExportFormat::Word,
            &out,
            true,
        )
        .unwrap_err();
        assert!(err.to_string().contains("edits.json"), "{err}");
        assert!(!out.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
