//! The recordings listed on the app's home screen.

use std::path::{Path, PathBuf};

use instruo_core::{Session, Timestamp, edits::EDITS_FILE};

/// One recording folder with a loadable `session.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recent {
    pub dir: PathBuf,
    pub title: String,
    pub started_at: Timestamp,
    pub steps: usize,
    /// An `edits.json` exists next to the recording.
    pub edited: bool,
}

/// Up to `limit` recordings under `root`, newest `started_at` first (ties by
/// folder name, descending). Folders that cannot be read are skipped.
pub fn recent_sessions(root: &Path, limit: usize) -> Vec<Recent> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Recent> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let dir = e.path();
            let session = Session::load(&dir).ok()?;
            Some(Recent {
                edited: dir.join(EDITS_FILE).is_file(),
                title: session.title,
                started_at: session.started_at,
                steps: session.steps.len(),
                dir,
            })
        })
        .collect();
    found.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| b.dir.file_name().cmp(&a.dir.file_name()))
    });
    found.truncate(limit);
    found
}

/// `%LOCALAPPDATA%\instruo\sessions`, where `instruo record` saves by default.
pub fn sessions_root() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("instruo").join("sessions"))
}

/// `ts` in time zone `tz` as `YYYY-MM-DD HH:MM`, as the home screen shows it
/// (the GUI passes the system time zone).
pub fn fmt_minute(ts: Timestamp, tz: &jiff::tz::TimeZone) -> String {
    ts.to_zoned_datetime(tz.clone())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("instruo-app-recent-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn add(root: &Path, folder: &str, title: &str, secs: i64) -> PathBuf {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        Session::new(title, Timestamp::from_second(secs).unwrap())
            .save(&dir)
            .unwrap();
        dir
    }

    #[test]
    fn recent_sorted_newest_first_and_skips_broken() {
        let root = root("sorted");
        add(&root, "a", "old", 100);
        let mid = add(&root, "b", "mid", 200);
        add(&root, "c", "new", 300);
        let broken = root.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("session.json"), "{ not json").unwrap();
        fs::write(root.join("stray.txt"), "x").unwrap();
        fs::write(mid.join(EDITS_FILE), "{}").unwrap();

        let got = recent_sessions(&root, 10);
        let titles: Vec<_> = got.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["new", "mid", "old"]);
        assert_eq!(got[1].dir, mid);
        assert_eq!(got[1].steps, 0);
        assert_eq!(
            got.iter().map(|r| r.edited).collect::<Vec<_>>(),
            [false, true, false]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn recent_respects_limit() {
        let root = root("limit");
        for (i, f) in ["a", "b", "c"].into_iter().enumerate() {
            add(&root, f, f, i as i64);
        }
        let got = recent_sessions(&root, 2);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].title, "c");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn recent_ties_sort_by_folder_name_descending_and_missing_root_is_empty() {
        let root = root("ties");
        add(&root, "20260101", "x", 5);
        add(&root, "20260102", "y", 5);
        let got = recent_sessions(&root, 10);
        assert_eq!(got[0].title, "y");
        assert_eq!(got[1].title, "x");
        fs::remove_dir_all(&root).unwrap();
        assert!(recent_sessions(&root.join("nope"), 10).is_empty());
    }

    #[test]
    fn fmt_minute_shows_date_and_time() {
        let ts = Timestamp::from_second(1_780_000_000).unwrap();
        assert_eq!(fmt_minute(ts, &jiff::tz::TimeZone::UTC), "2026-05-28 20:26");
    }
}
