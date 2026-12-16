//! Icon keys and cache updates for files, open windows and audio sessions.
//! Pixel storage stays with the UI; workers retain keys, not image buffers.

pub mod files;
pub mod pixels;

use std::collections::{HashMap, HashSet};

fn write_key(key: &mut String, exe: &str) {
    key.clear();
    key.push_str("exe:");
    if exe.is_ascii() {
        key.push_str(exe);
        key.make_ascii_lowercase();
    } else {
        // Preserve contextual Unicode case conversion (including final sigma).
        key.push_str(&exe.to_lowercase());
    }
}

/// Reuse a caller's key buffer while painting executable fallback icons.
pub fn executable_icon<'a, T>(
    icons: &'a HashMap<String, T>,
    scratch: &mut String,
    exe: &str,
) -> Option<(&'a String, &'a T)> {
    write_key(scratch, exe);
    icons.get_key_value(scratch)
}

pub fn executable_key(exe: &str) -> Option<String> {
    if exe.is_empty() {
        return None;
    }
    let mut key = String::with_capacity(4 + exe.len());
    write_key(&mut key, exe);
    Some(key)
}

pub struct IconDelta<T> {
    pub loaded: Vec<(String, T)>,
    pub retired: Vec<String>,
}

#[derive(Default)]
pub struct ExecutableIcons {
    /// The current window and mixer reference bits for each loaded icon.
    resident: HashMap<String, u8>,
    scratch: String,
}

impl ExecutableIcons {
    /// Pass a complete snapshot of both windows and audio sessions. A failed
    /// lookup is tried once per snapshot, never permanently marked as sent.
    pub fn refresh<'a, T>(
        &mut self,
        paths: impl IntoIterator<Item = &'a str>,
        load: impl FnMut(&str) -> Option<T>,
    ) -> IconDelta<T> {
        self.refresh_sources(Some(paths), Some([]), load)
    }

    /// None leaves that source's references intact. Some(empty) explicitly
    /// drops them. A shared executable is retired only after both let go.
    pub fn refresh_sources<'a, T>(
        &mut self,
        windows: Option<impl IntoIterator<Item = &'a str>>,
        sessions: Option<impl IntoIterator<Item = &'a str>>,
        mut load: impl FnMut(&str) -> Option<T>,
    ) -> IconDelta<T> {
        const WINDOWS: u8 = 1;
        const SESSIONS: u8 = 2;
        if windows.is_none() && sessions.is_none() {
            return IconDelta {
                loaded: Vec::new(),
                retired: Vec::new(),
            };
        }
        let mut clear = 0;
        if windows.is_some() {
            clear |= WINDOWS;
        }
        if sessions.is_some() {
            clear |= SESSIONS;
        }
        for owners in self.resident.values_mut() {
            *owners &= !clear;
        }
        let mut loaded = Vec::new();
        let mut failed = HashSet::new();
        let windows = windows.into_iter().flatten().map(|path| (WINDOWS, path));
        let sessions = sessions.into_iter().flatten().map(|path| (SESSIONS, path));
        for (source, path) in windows.chain(sessions) {
            if path.is_empty() {
                continue;
            }
            write_key(&mut self.scratch, path);
            if let Some(owners) = self.resident.get_mut(&self.scratch) {
                *owners |= source;
            } else if !failed.contains(&self.scratch) {
                if let Some(pixels) = load(path) {
                    self.resident.insert(self.scratch.clone(), source);
                    loaded.push((self.scratch.clone(), pixels));
                } else {
                    failed.insert(self.scratch.clone());
                }
            }
        }

        let retired = self
            .resident
            .extract_if(|_, owners| *owners == 0)
            .map(|(key, _)| key)
            .collect();
        IconDelta { loaded, retired }
    }
}

/// Seed missing dock icons without overwriting artwork loaded at the dock's
/// own scale. Retired IDs must drop first in case a replacement follows.
pub fn update_fallbacks<'a, T: Clone + 'a>(
    cache: &mut HashMap<String, T>,
    incoming: impl IntoIterator<Item = (&'a String, &'a T)>,
    retired: &[String],
) -> bool {
    let mut changed = false;
    for id in retired {
        changed |= cache.remove(id).is_some();
    }
    for (id, pixels) in incoming {
        if !cache.contains_key(id) {
            cache.insert(id.clone(), pixels.clone());
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_updates_do_not_evict_window_icons_or_retain_stale_mixer_icons() {
        const OMIT: Option<[&str; 0]> = None;
        let mut icons = ExecutableIcons::default();
        let initial = icons.refresh_sources(Some(["A", "B"]), Some(["b", "C"]), |_| Some(1));
        assert_eq!(initial.loaded.len(), 3);
        let audio = icons.refresh_sources(OMIT, Some(["D"]), |_| Some(2));
        assert_eq!(audio.retired, ["exe:c"]);
        assert_eq!(audio.loaded, [("exe:d".into(), 2)]);
        let no_op = icons.refresh_sources(OMIT, OMIT, |_| Some(3));
        assert!(no_op.loaded.is_empty() && no_op.retired.is_empty());
        let crossover: IconDelta<u8> = icons.refresh_sources(Some(["d"]), Some(["b", "a"]), |_| {
            panic!("the ownership handoff must reuse the original icon")
        });
        assert!(crossover.loaded.is_empty() && crossover.retired.is_empty());
        assert_eq!(icons.refresh_sources(Some([]), OMIT, |_| Some(1)).retired, ["exe:d"]);
        assert_eq!(icons.refresh_sources(OMIT, Some([]), |_| Some(1)).retired.len(), 2);
        assert!(icons.resident.is_empty());
    }

    #[test]
    fn partial_icons_match_rebuilding_the_union_after_each_change() {
        let names = ["a", "b", "c", "d", "e"];
        let paths = |bits: usize| {
            names
                .iter()
                .enumerate()
                .filter_map(move |(i, &s)| (bits & (1 << i) != 0).then_some(s))
        };
        let mut cache = ExecutableIcons::default();
        let mut windows = 0;
        let mut sessions = 0;
        let mut current = HashSet::new();
        for i in 0..4096 {
            let next = (i * 941 + 17) % 1024;
            let read_windows = i % 3 != 0;
            let read_sessions = i % 5 != 0;
            if read_windows {
                windows = next & 31;
            }
            if read_sessions {
                sessions = next >> 5;
            }
            let delta = cache.refresh_sources(
                read_windows.then(|| paths(windows)),
                read_sessions.then(|| paths(sessions)),
                |_| Some(()),
            );
            for key in delta.retired {
                assert!(current.remove(&key));
            }
            for (key, ()) in delta.loaded {
                assert!(current.insert(key));
            }
            let expected = paths(windows | sessions)
                .filter_map(executable_key)
                .collect::<HashSet<_>>();
            assert_eq!(current, expected);
        }
    }

    #[test]
    fn dock_fallbacks_preserve_scaled_artwork_until_retired() {
        let mut cache = HashMap::from([("editor".to_owned(), 64)]);
        let batch = HashMap::from([("editor".to_owned(), 32), ("browser".to_owned(), 32)]);
        assert!(update_fallbacks(&mut cache, &batch, &[]));
        assert_eq!(cache["editor"], 64);
        assert_eq!(cache["browser"], 32);
        assert!(!update_fallbacks(&mut cache, &batch, &["gone".into()]));
        assert!(update_fallbacks(&mut cache, &batch, &["editor".into()]));
        assert_eq!(cache["editor"], 32);
    }

    #[test]
    fn keys_match_legacy_case_rules_for_windows_and_sessions() {
        assert_eq!(executable_key(""), None);
        for path in [r"C:\Apps\Code.exe", r"D:\ファイル\İ.example", "ΣΟΣ", "🔥.exe"] {
            assert_eq!(executable_key(path), Some(format!("exe:{}", path.to_lowercase())));
        }
    }

    #[test]
    fn fallback_key_is_borrowed_and_reused_between_frames() {
        let mut scratch = String::with_capacity(128);
        let icons = HashMap::from([("exe:editor.exe".to_owned(), 32), ("exe:σoς".to_owned(), 48)]);
        for (name, size) in [("EDITOR.EXE", 32), ("ΣOΣ", 48)] {
            let (key, value) = executable_icon(&icons, &mut scratch, name).unwrap();
            assert_eq!(key, &scratch);
            assert_eq!(*value, size);
            assert_eq!(scratch.capacity(), 128);
        }
        assert_eq!(executable_icon(&icons, &mut scratch, "gone.exe"), None);
    }

    #[test]
    fn transient_failure_retries_once_per_snapshot_and_recovers() {
        let mut icons = ExecutableIcons::default();
        let inputs = ["", "A.EXE", "a.exe", "A.exe"];
        let mut attempts = Vec::new();
        for (succeeds, delivered) in [(false, false), (false, false), (true, true), (true, false)] {
            let delta = icons.refresh(inputs, |path| {
                attempts.push(path.to_owned());
                succeeds.then_some(42)
            });
            assert!(delta.retired.is_empty());
            assert_eq!(icons.resident.len(), usize::from(succeeds));
            assert_eq!(delta.loaded.len(), usize::from(delivered));
            if delivered {
                assert_eq!(delta.loaded, [("exe:a.exe".to_owned(), 42)]);
            }
        }
        assert_eq!(attempts, ["A.EXE"; 3]);
    }

    #[test]
    fn a_remaining_session_keeps_the_icon_until_both_sources_are_gone() {
        let mut icons = ExecutableIcons::default();
        let windows = ["Editor.exe", "Player.exe"];
        let sessions = ["PLAYER.EXE"];
        let first = icons.refresh(windows.into_iter().chain(sessions), |_| Some(1));
        assert_eq!(first.loaded.len(), 2);
        assert!(first.retired.is_empty());
        let second = icons.refresh(sessions, |_| -> Option<u8> { panic!("already loaded") });
        assert!(second.loaded.is_empty());
        assert_eq!(second.retired, ["exe:editor.exe"]);
        assert_eq!(icons.refresh([], |_| Some(2)).retired, ["exe:player.exe"]);
        let reopened = icons.refresh(["Player.exe"], |_| Some(3));
        assert_eq!(reopened.loaded, [("exe:player.exe".to_owned(), 3)]);
    }

    #[test]
    fn cycling_through_distinct_programs_does_not_keep_historical_icons() {
        let mut icons = ExecutableIcons::default();
        let mut client = HashMap::new();
        for step in 0..1024 {
            let path = format!("program-{step}.exe");
            let delta = icons.refresh(["always.exe", &path, &path], |_| Some(step));
            for key in delta.retired {
                assert!(client.remove(&key).is_some());
            }
            client.extend(delta.loaded);
            assert_eq!(client.len(), 2);
            assert_eq!(icons.resident.len(), 2);
            assert_eq!(client["exe:always.exe"], 0);
            assert_eq!(client[&executable_key(&path).unwrap()], step);
        }
    }
}
