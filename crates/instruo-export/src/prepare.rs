//! One path from a recording to something the exporters accept, shared by
//! the command line and the editor app.

use std::{collections::BTreeMap, path::Path};

use instruo_core::{
    Point, Rect, Session,
    edits::{Edits, EditsError},
    ocr_cache::OcrCache,
    redact::{Exclusions, Redacted, Redactor, redact_edited},
};

use crate::{ExportOptions, RenderOptions};

/// Document-control values that beat the ones in `edits.json`. Empty means
/// "use the file's value".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocOverrides {
    pub doc_number: String,
    pub revision: String,
    pub author: String,
}

/// An edited, redacted session and the options to export it with.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub redacted: Redacted,
    pub options: ExportOptions,
    /// Screenshots that exist on disk but had no valid OCR cache entry, so
    /// their text was not scanned.
    pub unscanned: Vec<String>,
}

/// Applies `edits` to `raw`, redacts it (including screenshot text from the
/// cached OCR words) and builds the export options. Never runs OCR: callers
/// fill `ocr` first and decide what to do about `unscanned`.
#[allow(clippy::too_many_arguments)]
pub fn prepare_export(
    session_dir: &Path,
    raw: &Session,
    edits: &Edits,
    redactor: &Redactor,
    exclusions: &Exclusions,
    ocr: &OcrCache,
    overrides: &DocOverrides,
    render: RenderOptions,
) -> Result<Prepared, EditsError> {
    let mut redacted = redact_edited(raw, edits, redactor, exclusions)?;

    // The edited session's files are exactly what the export renders.
    let shots: BTreeMap<String, Point> = redacted
        .session()
        .steps
        .iter()
        .filter_map(|s| s.screenshot.as_ref())
        .map(|s| (s.file.clone(), s.origin))
        .collect();
    let mut unscanned = Vec::new();
    for (file, origin) in shots {
        match ocr.lookup(session_dir, &file) {
            Some(lines) => {
                let rects: Vec<Rect> = redactor
                    .sensitive_words(lines)
                    .into_iter()
                    .map(|r| Rect {
                        left: r.left + origin.x,
                        top: r.top + origin.y,
                        right: r.right + origin.x,
                        bottom: r.bottom + origin.y,
                    })
                    .collect();
                redacted.add_rects(&file, &rects);
            }
            None if session_dir.join(&file).exists() => unscanned.push(file),
            None => {} // exported without an image
        }
    }

    // An override replaces the file's value when given. The exporters do not
    // redact these fields, so they all go through the redactor here.
    let doc = &edits.document;
    let pick =
        |over: &str, file: &str| redactor.redact_text(if over.is_empty() { file } else { over });
    let options = ExportOptions {
        doc_number: pick(&overrides.doc_number, &doc.doc_number),
        revision: pick(&overrides.revision, &doc.revision),
        author: pick(&overrides.author, &doc.author),
        purpose: redactor.redact_text(&doc.purpose),
        scope: redactor.redact_text(&doc.scope),
        prerequisites: redactor.redact_text(&doc.prerequisites),
        render,
    };
    Ok(Prepared {
        redacted,
        options,
        unscanned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use instruo_core::{
        Action, MouseButton, Point, Rect, Screenshot, Session, Step, Timestamp, WindowInfo,
        edits::Edits,
        ocr_cache::OcrCache,
        redact::{Exclusions, OcrWord, Redactor},
    };
    use std::{fs, path::PathBuf};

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

    fn word(text: &str, left: i32) -> OcrWord {
        OcrWord {
            text: text.into(),
            bounds: Rect {
                left,
                top: 10,
                right: left + 40,
                bottom: 20,
            },
        }
    }

    /// Two steps with their own white PNGs.
    fn setup(name: &str) -> (PathBuf, Session) {
        let dir =
            std::env::temp_dir().join(format!("instruo-prepare-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("shots")).unwrap();
        for f in ["shots/0001.png", "shots/0002.png"] {
            image::RgbImage::from_pixel(4, 4, image::Rgb([255, 255, 255]))
                .save(dir.join(f))
                .unwrap();
        }
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        s.steps = vec![step("shots/0001.png"), step("shots/0002.png")];
        (dir, s)
    }

    fn cache_all(dir: &std::path::Path, lines: Vec<Vec<OcrWord>>) -> OcrCache {
        let mut c = OcrCache::default();
        for f in ["shots/0001.png", "shots/0002.png"] {
            c.insert(dir, f, lines.clone()).unwrap();
        }
        c
    }

    fn run(
        dir: &std::path::Path,
        s: &Session,
        edits: &Edits,
        redactor: &Redactor,
        cache: &OcrCache,
        overrides: &DocOverrides,
    ) -> Prepared {
        prepare_export(
            dir,
            s,
            edits,
            redactor,
            &Exclusions::default(),
            cache,
            overrides,
            RenderOptions::default(),
        )
        .unwrap()
    }

    fn email_line() -> Vec<Vec<OcrWord>> {
        vec![vec![word("mail", 10), word("jane@example.com", 50)]]
    }

    #[test]
    fn cached_words_become_screen_masks() {
        let (dir, s) = setup("masks");
        let cache = cache_all(&dir, email_line());
        let p = run(
            &dir,
            &s,
            &Edits::for_session(&s),
            &Redactor::new(&[]).unwrap(),
            &cache,
            &DocOverrides::default(),
        );
        for i in 0..2 {
            let mask = p.redacted.mask(i).unwrap();
            assert!(
                mask.rects.iter().any(|r| r.left == 150 && r.top == 210),
                "{:?}",
                mask.rects
            );
        }
        assert!(p.unscanned.is_empty());
    }

    #[test]
    fn prepare_export_reports_unscanned_files() {
        let (dir, s) = setup("unscanned");
        let mut cache = OcrCache::default();
        cache.insert(&dir, "shots/0001.png", email_line()).unwrap();
        let p = run(
            &dir,
            &s,
            &Edits::for_session(&s),
            &Redactor::new(&[]).unwrap(),
            &cache,
            &DocOverrides::default(),
        );
        assert_eq!(p.unscanned, ["shots/0002.png"]);
    }

    #[test]
    fn missing_png_is_not_unscanned() {
        let (dir, s) = setup("gone");
        fs::remove_file(dir.join("shots/0002.png")).unwrap();
        let mut cache = OcrCache::default();
        cache.insert(&dir, "shots/0001.png", email_line()).unwrap();
        let p = run(
            &dir,
            &s,
            &Edits::for_session(&s),
            &Redactor::new(&[]).unwrap(),
            &cache,
            &DocOverrides::default(),
        );
        assert!(p.unscanned.is_empty());
    }

    #[test]
    fn terms_change_without_rescan() {
        let (dir, s) = setup("terms");
        let cache = cache_all(&dir, vec![vec![word("ASML", 10)]]);
        let mut edits = Edits::for_session(&s);
        let plain = run(
            &dir,
            &s,
            &edits,
            &Redactor::new(&[]).unwrap(),
            &cache,
            &DocOverrides::default(),
        );
        assert!(plain.redacted.mask(0).unwrap().rects.is_empty());
        edits.redaction.always_black_out = vec!["asml".into()];
        let redactor = Redactor::new(&[])
            .unwrap()
            .with_terms(&edits.redaction.always_black_out);
        let p = run(
            &dir,
            &s,
            &edits,
            &redactor,
            &cache,
            &DocOverrides::default(),
        );
        assert!(
            p.redacted
                .mask(0)
                .unwrap()
                .rects
                .iter()
                .any(|r| r.left == 110 && r.top == 210)
        );
    }

    #[test]
    fn document_fields_are_redacted_and_overridden() {
        let (dir, s) = setup("doc");
        let mut edits = Edits::for_session(&s);
        edits.document.purpose = "write to jane@example.com".into();
        edits.document.doc_number = "WI-1".into();
        edits.document.author = "Ann".into();
        let overrides = DocOverrides {
            doc_number: "WI-2".into(),
            ..Default::default()
        };
        let p = run(
            &dir,
            &s,
            &edits,
            &Redactor::new(&[]).unwrap(),
            &OcrCache::default(),
            &overrides,
        );
        assert_eq!(p.options.purpose, "write to [REDACTED]");
        assert_eq!(p.options.doc_number, "WI-2");
        assert_eq!(p.options.author, "Ann");
    }
}
