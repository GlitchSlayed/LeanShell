//! The file worker is the only producer of these keys. It sends ordered
//! deltas so both the UI's pixels and its render-target bitmaps stay bounded
//! without scanning the app catalogue or waiting for the launcher to hide.

use std::collections::HashMap;

use super::IconDelta;
use crate::FileHit;

/// Covers both shared file types and per-file icons (e.g. shortcuts).
/// The largest launcher result page has 30 rows.
const CAPACITY: usize = 512;

#[derive(Default)]
pub struct FileIcons {
    last_used: HashMap<String, u64>,
    page: u64,
}

/// Owns only the paths still needed after the text results move to the UI.
pub struct Pending<'a> {
    cache: &'a mut FileIcons,
    missing: Vec<(String, String)>,
}

impl FileIcons {
    /// Mark every resident key on this page before deciding what can go.
    /// Duplicate missing types retain their distinct fallback paths: a file
    /// can disappear between the index lookup and the shell's icon lookup.
    pub fn plan(&mut self, hits: &[FileHit]) -> Pending<'_> {
        if self.page == u64::MAX {
            for stamp in self.last_used.values_mut() {
                *stamp = 0;
            }
            self.page = 0;
        }
        self.page += 1;
        let mut missing = Vec::new();
        for hit in hits {
            if let Some(stamp) = self.last_used.get_mut(&hit.icon_key) {
                *stamp = self.page;
            } else if hit.icon_key.starts_with("file:") {
                missing.push((hit.icon_key.clone(), hit.path.clone()));
            }
        }
        Pending { cache: self, missing }
    }

    /// Retire a whole old page at a time. No scan on a cache hit, failed
    /// lookup or ordinary insertion. Never evict a currently displayed key.
    fn make_room(&mut self, retired: &mut Vec<String>) -> bool {
        if self.last_used.len() < CAPACITY {
            return true;
        }
        let oldest = self.last_used.values().copied().min().unwrap_or(self.page);
        if oldest == self.page {
            return false;
        }
        retired.extend(
            self.last_used
                .extract_if(|_, stamp| *stamp == oldest)
                .map(|(key, _)| key),
        );
        true
    }
}

impl Pending<'_> {
    /// Send the entire delta even if a newer query cancels the remaining
    /// lookups. Otherwise the producer and the UI would disagree on residency.
    pub fn resolve<T>(
        self,
        mut cancelled: impl FnMut() -> bool,
        mut load: impl FnMut(&str) -> Option<T>,
    ) -> IconDelta<T> {
        let mut loaded = Vec::new();
        let mut retired = Vec::new();
        for (key, path) in self.missing {
            if cancelled() {
                break;
            }
            if self.cache.last_used.contains_key(&key) {
                continue;
            }
            if let Some(pixels) = load(&path) {
                if !self.cache.make_room(&mut retired) {
                    break;
                }
                self.cache.last_used.insert(key.clone(), self.cache.page);
                loaded.push((key, pixels));
            }
        }
        IconDelta { loaded, retired }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(n: usize) -> FileHit {
        FileHit {
            name: format!("sample{n}"),
            path: format!("icons/{n}"),
            is_folder: false,
            highlights: Vec::new(),
            icon_key: if n.is_multiple_of(2) {
                format!("file:.type{n}")
            } else {
                format!("file:icons/{n}.lnk")
            },
        }
    }

    #[test]
    fn a_missing_file_does_not_poison_other_paths_or_other_sources() {
        let mut cache = FileIcons::default();
        let mut rows = vec![hit(0), hit(1), hit(2), hit(3)];
        rows[1].icon_key = rows[0].icon_key.clone();
        rows[2].icon_key = rows[0].icon_key.clone();
        rows[3].icon_key = "exe:editor".to_owned();
        let mut paths = Vec::new();
        let delta = cache.plan(&rows).resolve(
            || false,
            |path| {
                paths.push(path.to_owned());
                (path == "icons/1").then_some(7)
            },
        );
        assert_eq!(paths, ["icons/0", "icons/1"]);
        assert_eq!(delta.loaded, [(rows[0].icon_key.clone(), 7)]);
        assert!(delta.retired.is_empty());
        let warm = cache.plan(&rows).resolve::<()>(|| false, |_| panic!("already loaded"));
        assert!(warm.loaded.is_empty() && warm.retired.is_empty());
    }

    #[test]
    fn pin_current_keys_before_evicting_and_publish_partial_work_on_cancel() {
        let mut cache = FileIcons::default();
        for i in 0..CAPACITY {
            let delta = cache.plan(&[hit(i)]).resolve(|| false, |_| Some(i));
            assert!(delta.retired.is_empty());
        }
        let rows = [hit(CAPACITY), hit(CAPACITY + 1), hit(0)];
        let failed = cache.plan(&rows[..2]).resolve::<()>(|| false, |_| None);
        assert!(failed.loaded.is_empty() && failed.retired.is_empty());
        assert_eq!(cache.last_used.len(), CAPACITY);
        let mut checks = 0;
        let delta = cache.plan(&rows).resolve(
            || {
                checks += 1;
                checks > 1
            },
            |_| Some(1),
        );
        assert_eq!(delta.loaded, [(rows[0].icon_key.clone(), 1)]);
        assert_eq!(delta.retired, [hit(1).icon_key]);
        let retry = cache.plan(&rows).resolve(|| false, |_| Some(2));
        assert_eq!(retry.loaded, [(rows[1].icon_key.clone(), 2)]);
        assert_eq!(retry.retired, [hit(2).icon_key]);
        assert!(cache.last_used.contains_key(&hit(0).icon_key));
    }

    #[test]
    fn long_mixed_sessions_keep_the_consumer_and_worker_in_sync() {
        let mut cache = FileIcons::default();
        let mut displayed = HashMap::new();
        for page in 0..400 {
            let mut rows: Vec<_> = (0..29).map(|n| hit(page * 29 + n + 1)).collect();
            rows.push(hit(0));
            let delta = cache.plan(&rows).resolve(|| false, |_| Some(page));
            for key in delta.retired {
                assert!(displayed.remove(&key).is_some());
            }
            for (key, value) in delta.loaded {
                assert!(displayed.insert(key, value).is_none());
            }
            assert!(displayed.len() <= CAPACITY);
            assert_eq!(displayed.len(), cache.last_used.len());
            assert!(rows.iter().all(|row| displayed.contains_key(&row.icon_key)));
            assert_eq!(displayed[&hit(0).icon_key], 0);
        }
    }

    #[test]
    fn an_oversized_page_cannot_retire_its_own_new_keys() {
        let mut cache = FileIcons::default();
        let rows: Vec<_> = (0..CAPACITY + 1).map(hit).collect();
        let delta = cache.plan(&rows).resolve(|| false, |_| Some(()));
        assert_eq!(delta.loaded.len(), CAPACITY);
        assert!(delta.retired.is_empty());
        cache.page = u64::MAX;
        let delta = cache.plan(&rows[CAPACITY..]).resolve(|| false, |_| Some(()));
        assert_eq!(delta.retired.len(), CAPACITY);
        assert_eq!(delta.loaded.len(), 1);
    }
}
