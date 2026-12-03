//! Fills a recording's OCR cache in the background. The scanner is passed
//! in (the Windows OCR engine in the app, a fake in tests), so this module
//! stays portable.

use std::{collections::BTreeSet, path::Path};

use instruo_core::{Session, ocr_cache::OcrCache, redact::OcrWord};

/// The distinct screenshot files of `session`, sorted.
pub fn screenshot_files(session: &Session) -> Vec<String> {
    session
        .steps
        .iter()
        .filter_map(|s| s.screenshot.as_ref())
        .map(|s| s.file.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Scans the files of `files` that have no valid cache entry, one at a
/// time. After each file it is inserted, the cache is saved to `ocr.json`
/// and `progress(done, total)` is called. The first scanner error stops the
/// job; files scanned before it stay in `cache`.
///
/// Saving is best effort: the cache is derived data, and a failed save only
/// means the file is scanned again next time.
pub fn run_ocr_job(
    session_dir: &Path,
    files: &[String],
    cache: &mut OcrCache,
    mut scan: impl FnMut(&Path) -> anyhow::Result<Vec<Vec<OcrWord>>>,
    mut progress: impl FnMut(usize, usize),
) -> anyhow::Result<()> {
    let todo = cache.missing(session_dir, files);
    let total = todo.len();
    for (i, file) in todo.iter().enumerate() {
        let lines = scan(&session_dir.join(file))?;
        cache.insert(session_dir, file, lines)?;
        let _ = cache.save(session_dir);
        progress(i + 1, total);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use instruo_core::Rect;
    use std::{fs, path::PathBuf};

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("instruo-app-ocrjob-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("shots")).unwrap();
        dir
    }

    fn files(dir: &Path) -> Vec<String> {
        let names: Vec<String> = (1..=3).map(|i| format!("shots/000{i}.png")).collect();
        for (i, f) in names.iter().enumerate() {
            fs::write(dir.join(f), vec![b'x'; i + 1]).unwrap();
        }
        names
    }

    fn word(text: &str) -> Vec<Vec<OcrWord>> {
        vec![vec![OcrWord {
            text: text.into(),
            bounds: Rect {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            },
        }]]
    }

    #[test]
    fn ocr_job_scans_only_missing_and_saves_each() {
        let dir = temp("each");
        let files = files(&dir);
        let mut cache = OcrCache::default();
        cache.insert(&dir, &files[0], word("cached")).unwrap();
        let mut scanned = Vec::new();
        let mut saved_before_scan = Vec::new();
        run_ocr_job(
            &dir,
            &files,
            &mut cache,
            |path| {
                saved_before_scan.push(OcrCache::load(&dir).files.len());
                scanned.push(path.to_path_buf());
                Ok(word("found"))
            },
            |_, _| {},
        )
        .unwrap();
        assert_eq!(scanned, [dir.join(&files[1]), dir.join(&files[2])]);
        // Nothing on disk before the first scan, the first scan saved before
        // the second one started.
        assert_eq!(saved_before_scan, [0, 2]);
        let on_disk = OcrCache::load(&dir);
        assert_eq!(on_disk.files.len(), 3);
        assert!(on_disk.missing(&dir, &files).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ocr_job_reports_failure_once_and_stops() {
        let dir = temp("fail");
        let files = files(&dir);
        let mut cache = OcrCache::default();
        let mut calls = 0;
        let result = run_ocr_job(
            &dir,
            &files,
            &mut cache,
            |_| {
                calls += 1;
                if calls == 2 {
                    anyhow::bail!("engine broke")
                }
                Ok(word("ok"))
            },
            |_, _| {},
        );
        assert_eq!(result.unwrap_err().to_string(), "engine broke");
        assert_eq!(calls, 2, "the job goes on after a failure");
        assert!(cache.lookup(&dir, &files[0]).is_some());
        assert_eq!(cache.missing(&dir, &files), &files[1..]);
        assert!(OcrCache::load(&dir).lookup(&dir, &files[0]).is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ocr_job_progress_messages() {
        let dir = temp("progress");
        let files = files(&dir);
        let mut cache = OcrCache::default();
        cache.insert(&dir, &files[2], word("cached")).unwrap();
        let mut messages = Vec::new();
        run_ocr_job(
            &dir,
            &files,
            &mut cache,
            |_| Ok(word("ok")),
            |k, n| messages.push((k, n)),
        )
        .unwrap();
        assert_eq!(messages, [(1, 2), (2, 2)]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn screenshot_files_are_distinct_and_sorted() {
        let mut s = Session::new("t", instruo_core::Timestamp::UNIX_EPOCH);
        for f in ["b.png", "a.png", "b.png"] {
            s.steps.push(instruo_core::Step {
                at_ms: 0,
                action: instruo_core::Action::Click {
                    button: instruo_core::MouseButton::Left,
                },
                point: None,
                element: None,
                window: instruo_core::WindowInfo::default(),
                screenshot: Some(instruo_core::Screenshot {
                    file: f.into(),
                    origin: instruo_core::Point { x: 0, y: 0 },
                    width: 4,
                    height: 4,
                }),
                text: None,
                manual_redactions: Vec::new(),
            });
        }
        assert_eq!(screenshot_files(&s), ["a.png", "b.png"]);
    }
}
