//! Reconcile a complete app scan with the catalogue already shown.
//! The platform enumerator owns and de-duplicates the opaque icon sources.

use crate::{AppEntry, app_lookup::AppLookup};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub struct Catalogue {
    entries: Arc<AppLookup>,
    /// Track all IDs, not just successfully fetched icons: the dock may
    /// already have its own higher-resolution artwork for a failed lookup.
    index: HashMap<String, Slot>,
    missing: usize,
}

struct Slot {
    row: usize,
    loaded: bool,
}

pub struct AppSnapshot {
    pub entries: Arc<AppLookup>,
    pub retired: Vec<String>,
}

pub struct Scan<T> {
    /// No event is needed for an unchanged catalogue.
    pub update: Option<AppSnapshot>,
    /// Only sources for missing or changed icons remain alive.
    pub pending: Vec<(usize, T)>,
}

impl Catalogue {
    /// Accept only a complete, de-duplicated enumeration. Sort once per scan,
    /// caching the lowercase names rather than allocating on each comparison.
    pub fn scan<T>(&mut self, mut items: Vec<(AppEntry, T)>) -> Scan<T> {
        items.sort_by_cached_key(|(app, _)| app.name.to_lowercase());
        let mut pending = Vec::new();
        if self.entries.iter().eq(items.iter().map(|(app, _)| app)) {
            if self.missing != 0 {
                for (index, (app, source)) in items.into_iter().enumerate() {
                    if !self.index.get(&app.id).is_some_and(|slot| slot.loaded) {
                        pending.push((index, source));
                    }
                }
            }
            return Scan { update: None, pending };
        }

        let mut entries = Vec::with_capacity(items.len());
        let mut next = HashMap::with_capacity(items.len());
        let mut retired = Vec::new();
        for (row, (app, source)) in items.into_iter().enumerate() {
            let (key, loaded) = match self.index.remove_entry(&app.id) {
                Some((key, previous)) if self.entries[previous.row] == app => (key, previous.loaded),
                Some((key, _)) => {
                    retired.push(key.clone());
                    (key, false)
                }
                None => (app.id.clone(), false),
            };
            if !loaded {
                pending.push((row, source));
            }
            next.insert(key, Slot { row, loaded });
            entries.push(app);
        }
        retired.extend(self.index.drain().map(|(key, _)| key));
        self.index = next;
        self.missing = pending.len();
        self.entries = Arc::new(AppLookup::new(entries));
        let update = AppSnapshot {
            entries: Arc::clone(&self.entries),
            retired,
        };
        Scan {
            update: Some(update),
            pending,
        }
    }

    /// The worker consumes the pending rows before requesting another scan.
    pub fn mark_loaded(&mut self, index: usize) -> Option<&str> {
        let id = self.entries.get(index)?.id.as_str();
        let slot = self.index.get_mut(id)?;
        if !slot.loaded {
            slot.loaded = true;
            self.missing -= 1;
        }
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn app(id: &str, name: &str) -> AppEntry {
        AppEntry {
            id: id.into(),
            name: name.into(),
            aliases: vec![name.to_lowercase()],
            path: Some(format!("{id}.exe")),
        }
    }

    #[test]
    fn unchanged_scan_sends_no_catalogue_but_retries_failed_icons() {
        let mut catalogue = Catalogue::default();
        let input = || vec![(app("z", "Zulu"), 8), (app("a", "Äpp"), 3), (app("b", "alpha"), 7)];
        let first = catalogue.scan(input());
        let snapshot = first.update.unwrap();
        assert_eq!(
            snapshot.entries.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["b", "z", "a"]
        );
        assert_eq!(first.pending, [(0, 7), (1, 8), (2, 3)]);
        assert_eq!(catalogue.mark_loaded(0), Some("b"));
        assert_eq!(catalogue.mark_loaded(2), Some("a"));
        let retry = catalogue.scan(input());
        assert!(retry.update.is_none());
        assert_eq!(retry.pending, [(1, 8)]);
        assert_eq!(catalogue.mark_loaded(1), Some("z"));
        assert!(catalogue.scan(input()).pending.is_empty());
        assert!(Arc::ptr_eq(&snapshot.entries, &catalogue.entries));
    }

    #[test]
    fn changed_paths_and_removals_retire_only_their_icons() {
        let mut catalogue = Catalogue::default();
        catalogue.scan(vec![
            (app("a", "App"), ()),
            (app("b", "Browser"), ()),
            (app("c", "Chat"), ()),
        ]);
        for i in 0..3 {
            assert!(catalogue.mark_loaded(i).is_some());
        }
        let mut moved = app("b", "Browser");
        moved.path = Some("other.exe".into());
        let second = catalogue.scan(vec![(moved, 1), (app("c", "Chat"), 2)]);
        let mut retired = second.update.unwrap().retired;
        retired.sort();
        assert_eq!(retired, ["a", "b"]);
        assert_eq!(second.pending, [(0, 1)]);
        assert_eq!(catalogue.mark_loaded(0), Some("b"));
        assert_eq!(catalogue.index["c"].row, 1);
        let empty = catalogue.scan(Vec::<(AppEntry, ())>::new()).update.unwrap();
        assert!(empty.entries.is_empty());
        assert_eq!(empty.retired.len(), 2);
        assert!(catalogue.index.is_empty());
    }

    #[test]
    fn missing_launcher_icons_still_retire_independent_dock_artwork() {
        let mut catalogue = Catalogue::default();
        catalogue.scan(vec![(app("a", "Original"), ()), (app("b", "Removed"), ())]);
        // Neither launcher icon succeeded, but both may have dock artwork.
        let changed = catalogue.scan(vec![(app("a", "Replacement"), 9)]);
        let mut retired = changed.update.unwrap().retired;
        retired.sort();
        assert_eq!(retired, ["a", "b"]);
        assert_eq!(changed.pending, [(0, 9)]);
        assert_eq!(catalogue.mark_loaded(0), Some("a"));
        assert_eq!(catalogue.mark_loaded(0), Some("a"));
        assert!(catalogue.scan(vec![(app("a", "Replacement"), 9)]).pending.is_empty());
    }

    #[test]
    fn cached_sources_drop_before_new_icons_load_and_equal_names_are_stable() {
        struct Source<'a>(&'a Cell<usize>);
        impl Drop for Source<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let dropped = Cell::new(0);
        let mut catalogue = Catalogue::default();
        catalogue.scan(vec![(app("b", "same"), ()), (app("a", "Same"), ())]);
        assert_eq!(catalogue.mark_loaded(0), Some("b"));
        let scan = catalogue.scan(vec![
            (app("b", "same"), Source(&dropped)),
            (app("a", "Same"), Source(&dropped)),
        ]);
        assert!(scan.update.is_none());
        assert_eq!(dropped.get(), 1);
        assert_eq!(scan.pending.len(), 1);
        drop(scan);
        assert_eq!(dropped.get(), 2);
    }
}
