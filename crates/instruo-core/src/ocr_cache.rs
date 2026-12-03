//! Cache of OCR results per screenshot, stored as `ocr.json` in the session
//! folder. It holds the words OCR found (in image pixels), not masks, so
//! changing the terms or patterns re-runs the matching without a new scan.
//!
//! It is derived data: a missing, unreadable or outdated file just means the
//! screenshots are scanned again.

use std::{collections::BTreeMap, fs, io, path::Path, time::UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::redact::OcrWord;

pub const OCR_CACHE_FILE: &str = "ocr.json";
const OCR_CACHE_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OcrCache {
    pub format_version: u32,
    /// Keyed by `Screenshot.file`, relative to the session folder.
    pub files: BTreeMap<String, CachedOcr>,
}

/// OCR result of one screenshot, valid while the PNG keeps its size and
/// modification time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedOcr {
    pub size: u64,
    /// Milliseconds since the UNIX epoch.
    pub modified_ms: u64,
    /// Words per line; bounds are image pixels.
    pub lines: Vec<Vec<OcrWord>>,
}

/// Size and mtime of `path`; `None` if the file is missing or its mtime
/// cannot be read (then no cache entry can be trusted).
fn fingerprint(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let ms = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some((meta.len(), u64::try_from(ms).ok()?))
}

impl OcrCache {
    /// A missing, unreadable or differently versioned file gives an empty
    /// cache.
    pub fn load(session_dir: &Path) -> OcrCache {
        fs::read_to_string(session_dir.join(OCR_CACHE_FILE))
            .ok()
            .and_then(|s| serde_json::from_str::<OcrCache>(&s).ok())
            .filter(|c| c.format_version == OCR_CACHE_FORMAT_VERSION)
            .unwrap_or_default()
    }

    pub fn save(&self, session_dir: &Path) -> io::Result<()> {
        let mut out = self.clone();
        out.format_version = OCR_CACHE_FORMAT_VERSION;
        let json = serde_json::to_string(&out).map_err(io::Error::other)?;
        // Write-then-rename so a crash never leaves a truncated file.
        let tmp = session_dir.join(format!("{OCR_CACHE_FILE}.tmp"));
        fs::write(&tmp, json)?;
        fs::rename(tmp, session_dir.join(OCR_CACHE_FILE))
    }

    /// The cached lines of `file`, only if the PNG still has the size and
    /// modification time they were scanned at.
    pub fn lookup(&self, session_dir: &Path, file: &str) -> Option<&[Vec<OcrWord>]> {
        let entry = self.files.get(file)?;
        let (size, modified_ms) = fingerprint(&session_dir.join(file))?;
        (entry.size == size && entry.modified_ms == modified_ms).then_some(entry.lines.as_slice())
    }

    /// Stores the scan of `file` as it is on disk now.
    pub fn insert(
        &mut self,
        session_dir: &Path,
        file: &str,
        lines: Vec<Vec<OcrWord>>,
    ) -> io::Result<()> {
        let (size, modified_ms) = fingerprint(&session_dir.join(file))
            .ok_or_else(|| io::Error::other(format!("cannot read size and time of {file}")))?;
        if self.format_version != OCR_CACHE_FORMAT_VERSION {
            self.format_version = OCR_CACHE_FORMAT_VERSION;
        }
        self.files.insert(
            file.to_string(),
            CachedOcr {
                size,
                modified_ms,
                lines,
            },
        );
        Ok(())
    }

    /// Files that exist on disk but have no valid cache entry.
    pub fn missing(&self, session_dir: &Path, files: &[String]) -> Vec<String> {
        files
            .iter()
            .filter(|f| session_dir.join(f).exists() && self.lookup(session_dir, f).is_none())
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("instruo-ocr-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn line() -> Vec<Vec<OcrWord>> {
        vec![vec![OcrWord {
            text: "hi".into(),
            bounds: Rect {
                left: 1,
                top: 2,
                right: 3,
                bottom: 4,
            },
        }]]
    }

    #[test]
    fn cache_hit_requires_same_size_and_mtime() {
        let dir = temp("hit");
        fs::write(dir.join("a.png"), b"one").unwrap();
        let mut c = OcrCache::default();
        c.insert(&dir, "a.png", line()).unwrap();
        assert_eq!(c.lookup(&dir, "a.png"), Some(line().as_slice()));
        assert!(c.missing(&dir, &["a.png".into()]).is_empty());
        fs::write(dir.join("a.png"), b"different bytes").unwrap();
        assert_eq!(c.lookup(&dir, "a.png"), None);
        assert_eq!(c.missing(&dir, &["a.png".into()]), ["a.png"]);
    }

    #[test]
    fn same_size_but_new_mtime_is_a_miss() {
        let dir = temp("mtime");
        fs::write(dir.join("a.png"), b"one").unwrap();
        let mut c = OcrCache::default();
        c.insert(&dir, "a.png", line()).unwrap();
        c.files.get_mut("a.png").unwrap().modified_ms += 1;
        assert_eq!(c.lookup(&dir, "a.png"), None);
    }

    #[test]
    fn files_not_on_disk_are_not_missing() {
        let dir = temp("gone");
        assert!(
            OcrCache::default()
                .missing(&dir, &["x.png".into()])
                .is_empty()
        );
    }

    #[test]
    fn corrupt_cache_loads_as_empty() {
        let dir = temp("corrupt");
        fs::write(dir.join(OCR_CACHE_FILE), "{").unwrap();
        assert_eq!(OcrCache::load(&dir), OcrCache::default());
    }

    #[test]
    fn other_version_loads_as_empty() {
        let dir = temp("version");
        fs::write(
            dir.join(OCR_CACHE_FILE),
            r#"{"format_version":2,"files":{"a.png":{"size":1,"modified_ms":1,"lines":[]}}}"#,
        )
        .unwrap();
        assert_eq!(OcrCache::load(&dir), OcrCache::default());
    }

    #[test]
    fn save_load_round_trip() {
        let dir = temp("round");
        fs::write(dir.join("a.png"), b"one").unwrap();
        let mut c = OcrCache::default();
        c.insert(&dir, "a.png", line()).unwrap();
        c.save(&dir).unwrap();
        let back = OcrCache::load(&dir);
        assert_eq!(back, c);
        assert_eq!(back.lookup(&dir, "a.png"), Some(line().as_slice()));
    }
}
