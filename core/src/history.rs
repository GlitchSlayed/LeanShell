//! Launch history for ranking frequently and recently launched apps higher.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub count: u32,
    pub last: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    #[serde(default)]
    apps: HashMap<String, Usage>,
    #[serde(skip)]
    path: PathBuf,
}

impl History {
    /// Do not treat unreadable data or a newer schema as an empty history.
    /// Track launches in memory for this session without replacing that file.
    pub fn load_from_path(path: PathBuf) -> Self {
        let mut history: Self = match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(parsed) => parsed,
                Err(_) => return Self::default(),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(_) => return Self::default(),
        };
        history.path = path;
        history
    }

    pub fn record(&mut self, id: &str, now: u64) {
        if let Some(usage) = self.apps.get_mut(id) {
            usage.count = usage.count.saturating_add(1);
            usage.last = now;
        } else {
            self.apps.insert(id.to_owned(), Usage { count: 1, last: now });
        }

        // The launch already succeeded. A failed history write must not
        // report the launch as failed or discard the in-memory update.
        if !self.path.as_os_str().is_empty()
            && let Ok(text) = toml::to_string(self)
        {
            let _ = replace_history(&self.path, text.as_bytes());
        }
    }

    pub fn get_usage(&self, id: &str) -> Option<&Usage> {
        self.apps.get(id)
    }

    /// Increases an app's score with its launch count and recent use.
    pub fn boost(&self, id: &str, now: u64) -> u32 {
        let Some(usage) = self.apps.get(id) else {
            return 0;
        };
        let recency = match now.saturating_sub(usage.last) {
            age if age < 60 * 60 => 4.0,
            age if age < 24 * 60 * 60 => 2.0,
            age if age < 7 * 24 * 60 * 60 => 1.0,
            _ => 0.5,
        };
        ((1.0 + usage.count as f64).ln() * 12.0 * recency) as u32
    }
}

/// Publish a complete write from the same directory, allocating the staging
/// name exclusively. A leftover stage never belongs to this writer.
fn replace_history(path: &Path, bytes: &[u8]) -> io::Result<()> {
    for attempt in 0..4 {
        let tmp = path.with_extension(format!("toml.{}.{attempt}.tmp", std::process::id()));
        let mut file = match File::create_new(&tmp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(bytes);
        drop(file);
        let result = written.and_then(|()| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return result;
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_or_unrecognized_history_stays_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.toml");
        for bytes in [
            b"[apps".as_slice(),
            &[0xff, 0xfe],
            b"version = 99",
            b"[apps.App]\ncount = 7\nlast = 8\nnew_field = true",
            b"[apps.App]\ncount = 7\nlast = false",
        ] {
            fs::write(&path, bytes).unwrap();
            let mut history = History::load_from_path(path.clone());
            history.record("new", 9);
            history.record("new", 10);
            assert_eq!(history.get_usage("new").unwrap().count, 2);
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn counters_saturate_and_staging_files_are_not_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.toml");
        let stale = path.with_extension(format!("toml.{}.0.tmp", std::process::id()));
        fs::write(&stale, "keep").unwrap();
        fs::write(&path, "[apps.App]\ncount = 4294967295\nlast = 1").unwrap();
        let mut history = History::load_from_path(path.clone());
        history.record("App", 25);
        history.record("Editor ☀", 32);
        let reopened = History::load_from_path(path);
        let saturated = reopened.get_usage("App").unwrap();
        assert_eq!((saturated.count, saturated.last), (u32::MAX, 25));
        assert_eq!(reopened.get_usage("Editor ☀").unwrap().last, 32);
        assert_eq!(fs::read_to_string(stale).unwrap(), "keep");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn failed_replacement_releases_only_our_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.toml");
        fs::create_dir(&path).unwrap();
        assert!(replace_history(&path, b"unused").is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn history_recording_and_boost() {
        let mut history = History::default();
        let now = 10000;
        history.record("app1", now);
        assert_eq!(history.get_usage("app1").unwrap().count, 1);
        assert!(history.boost("app1", now) > 0);
        assert_eq!(history.boost("nonexistent", now), 0);
    }
}
