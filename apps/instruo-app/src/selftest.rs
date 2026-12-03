//! `instruo-app --self-test <session-dir>`: opens a recording and renders
//! every shown step the way the editor and the export do, without a window.
//! It is the GUI's smoke test in CI and on machines without a display, and
//! never writes to the session folder.

use std::path::Path;

use anyhow::Context;
use instruo_core::{
    ocr_cache::OcrCache,
    redact::{Exclusions, Redactor},
};
use instruo_export::{DocOverrides, RenderOptions, prepare_export, render::render_step_layout};

use crate::doc::Doc;

/// Returns the line to print, e.g.
/// `self-test ok: 7 steps, 5 images, 0 missing screenshots`.
pub fn run(session_dir: &Path) -> anyhow::Result<String> {
    let doc = Doc::open(session_dir)?;
    let redactor = Redactor::new(&[])?.with_terms(&doc.edits.redaction.always_black_out);
    // Cached OCR only: the self-test never scans or writes the cache.
    let ocr = OcrCache::load(session_dir);
    let prepared = prepare_export(
        session_dir,
        &doc.raw,
        &doc.edits,
        &redactor,
        &Exclusions::default(),
        &ocr,
        &DocOverrides::default(),
        RenderOptions::default(),
    )?;
    let (mut images, mut missing) = (0, 0);
    for (i, step) in prepared.redacted.session().steps.iter().enumerate() {
        let mask = prepared
            .redacted
            .mask(i)
            .with_context(|| format!("step {} has no redaction mask", i + 1))?;
        match render_step_layout(session_dir, step, mask, RenderOptions::default())? {
            Some(_) => images += 1,
            None if step.screenshot.is_some() => missing += 1,
            None => {}
        }
    }
    let steps = doc.rows().iter().filter(|r| r.number.is_some()).count();
    Ok(format!(
        "self-test ok: {steps} steps, {images} images, {missing} missing screenshots"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use instruo_core::{
        Action, MouseButton, Point, Screenshot, Session, Step, Timestamp, WindowInfo,
    };
    use std::{fs, path::PathBuf};

    fn step(file: &str) -> Step {
        Step {
            at_ms: 0,
            action: Action::Click {
                button: MouseButton::Left,
            },
            point: Some(Point { x: 1, y: 1 }),
            element: None,
            window: WindowInfo::default(),
            screenshot: Some(Screenshot {
                file: file.into(),
                origin: Point { x: 0, y: 0 },
                width: 4,
                height: 4,
            }),
            text: None,
            manual_redactions: Vec::new(),
        }
    }

    fn listing(dir: &Path) -> Vec<(PathBuf, u64)> {
        let mut out = Vec::new();
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let path = e.path();
            if path.is_dir() {
                out.extend(listing(&path));
            } else {
                out.push((path, e.metadata().unwrap().len()));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn self_test_counts_missing_screenshots() {
        let dir = std::env::temp_dir().join(format!("instruo-app-selftest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("shots")).unwrap();
        let mut s = Session::new("t", Timestamp::UNIX_EPOCH);
        s.steps.push(step("shots/0001.png"));
        s.steps.push(step("shots/0002.png"));
        s.save(&dir).unwrap();
        image::RgbaImage::new(4, 4)
            .save(dir.join("shots/0001.png"))
            .unwrap();

        let before = listing(&dir);
        assert_eq!(
            run(&dir).unwrap(),
            "self-test ok: 2 steps, 1 images, 1 missing screenshots"
        );
        assert_eq!(listing(&dir), before, "the self-test wrote to the session");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn self_test_fails_without_a_recording() {
        let dir =
            std::env::temp_dir().join(format!("instruo-app-selftest-none-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(run(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
