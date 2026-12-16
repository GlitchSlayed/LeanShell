//! Match running windows to full executable paths or AppUserModelIDs.
//! Index only row positions; keep the shared catalogue as the source of truth.

use crate::AppEntry;
use std::{borrow::Cow, cmp::Ordering, ops::Deref};

fn path_text(path: &str) -> Cow<'_, str> {
    let mut path = path.trim().trim_matches('"');
    // Accept the extended-length prefix with either slash, as if slashes
    // had already been converted. Each successful match is four ASCII bytes.
    while matches!(path.as_bytes(), [b'\\' | b'/', b'\\' | b'/', b'?', b'\\' | b'/', ..]) {
        path = &path[4..];
    }
    if path.is_ascii() {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(path.replace('/', "\\").to_lowercase())
    }
}

fn path_order(left: &str, right: &str) -> Ordering {
    let fold = |b: u8| if b == b'/' { b'\\' } else { b.to_ascii_lowercase() };
    left.bytes().map(fold).cmp(right.bytes().map(fold))
}

fn id_order(left: &str, right: &str) -> Ordering {
    let fold = |b: u8| b.to_ascii_lowercase();
    left.bytes().map(fold).cmp(right.bytes().map(fold))
}

fn usable_exe(exe: &str) -> bool {
    !exe.is_empty()
        && !exe
            .rsplit(['\\', '/'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
}

/// Short and mutable collections such as pins need no persistent lookup table.
pub fn match_app<'a>(apps: &'a [AppEntry], exe: &str, aumid: Option<&str>) -> Option<&'a AppEntry> {
    if apps.is_empty() {
        return None;
    }
    if let Some(id) = aumid.filter(|id| !id.is_empty())
        && let Some(app) = apps.iter().find(|app| app.id.eq_ignore_ascii_case(id))
    {
        return Some(app);
    }
    if !usable_exe(exe) {
        return None;
    }
    let exe = path_text(exe);
    let matches = |path: &str| path_order(&path_text(path), &exe).is_eq();
    apps.iter()
        .find(|app| app.path.as_deref().is_some_and(matches) || matches(&app.id))
}

#[derive(Clone, Copy)]
enum Source {
    Path(usize),
    Id(usize),
}

impl Source {
    fn row(self) -> usize {
        match self {
            Self::Path(i) | Self::Id(i) => i,
        }
    }

    fn text(self, apps: &[AppEntry]) -> &str {
        match self {
            Self::Path(i) => apps[i].path.as_deref().unwrap_or_default(),
            Self::Id(i) => &apps[i].id,
        }
    }
}

#[derive(Default)]
pub struct AppLookup {
    apps: Box<[AppEntry]>,
    ids: Vec<usize>,
    paths: Vec<Source>,
}

impl Deref for AppLookup {
    type Target = [AppEntry];

    fn deref(&self) -> &[AppEntry] {
        &self.apps
    }
}

impl AppLookup {
    /// Build on the indexing worker, never while processing a window event.
    pub fn new(entries: Vec<AppEntry>) -> Self {
        let apps = entries.into_boxed_slice();
        if apps.len() < 16 {
            return Self {
                apps,
                ..Self::default()
            };
        }
        let mut ids: Vec<usize> = (0..apps.len()).collect();
        let path_count = apps.iter().filter(|app| app.path.is_some()).count();
        let mut paths = Vec::with_capacity(apps.len() + path_count);
        for (i, app) in apps.iter().enumerate() {
            if app.path.is_some() {
                paths.push(Source::Path(i));
            }
            paths.push(Source::Id(i));
        }
        // Stable sort and lower-bound searches preserve first-match semantics
        // even if one app's ID is another app's full path.
        ids.sort_by(|&a, &b| id_order(&apps[a].id, &apps[b].id));
        paths.sort_by(|a, b| path_order(&path_text(a.text(&apps)), &path_text(b.text(&apps))));
        Self { apps, ids, paths }
    }

    pub fn find(&self, exe: &str, aumid: Option<&str>) -> Option<&AppEntry> {
        if self.ids.is_empty() {
            return match_app(&self.apps, exe, aumid);
        }
        if let Some(id) = aumid.filter(|id| !id.is_empty()) {
            let at = self.ids.partition_point(|&i| id_order(&self.apps[i].id, id).is_lt());
            if let Some(&i) = self.ids.get(at)
                && self.apps[i].id.eq_ignore_ascii_case(id)
            {
                return Some(&self.apps[i]);
            }
        }
        if !usable_exe(exe) {
            return None;
        }
        let exe = path_text(exe);
        let compare = |key: &Source| path_order(&path_text(key.text(&self.apps)), &exe);
        let at = self.paths.partition_point(|key| compare(key).is_lt());
        let key = self.paths.get(at)?;
        compare(key).is_eq().then(|| &self.apps[key.row()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, path: Option<&str>) -> AppEntry {
        AppEntry {
            id: id.into(),
            name: id.into(),
            path: path.map(str::to_string),
            aliases: Vec::new(),
        }
    }

    #[test]
    fn full_path_matches_preserve_original_order_and_ids_take_priority() {
        let mut apps = vec![
            app("original", Some(r"C:\Tools\Editor.exe")),
            app("C:/Tools/Editor.exe", None),
            app("duplicate", Some(r"C:\Tools\editor.exe")),
            app("Pkg!App", None),
            app("PKG!APP", None),
        ];
        apps.extend((0..16).map(|i| app(&format!("extra-{i}"), None)));
        let index = AppLookup::new(apps.clone());
        let exe = r#"  "//?/\\?\C:\tools/EDITOR.exe" "#;
        for found in [match_app(&apps, exe, None), index.find(exe, None)] {
            assert_eq!(found, Some(&apps[0]));
        }
        assert_eq!(index.find(exe, Some("pkg!app")), Some(&apps[3]));
        assert_eq!(index.find(exe, Some("missing")), Some(&apps[0]));
        assert!(index.find(r"D:\Tools\Editor.exe", None).is_none());
        assert!(index.find("Editor.exe", None).is_none());
    }

    #[test]
    fn frame_host_needs_an_id_and_unicode_case_rules_differ_by_source() {
        let host = r"C:\Windows\ApplicationFrameHost.exe";
        let mut apps = vec![
            app("App!É", Some(host)),
            app("editor", Some(r"C:\Écran\ΣΟΣ\editor.exe")),
        ];
        apps.extend((0..16).map(|i| app(&format!("extra-{i}"), None)));
        let index = AppLookup::new(apps.clone());
        assert!(index.find(host, None).is_none());
        assert!(index.find(host, Some("app!é")).is_none());
        assert_eq!(index.find(host, Some("app!É")), Some(&apps[0]));
        assert_eq!(index.find("c:/écran/σος/editor.exe", None), Some(&apps[1]));
        assert!(index.find("", None).is_none());
    }

    #[test]
    fn small_collections_preserve_linear_matching_without_index_storage() {
        let index = AppLookup::new(vec![app("app", Some("editor.exe"))]);
        assert!(index.ids.is_empty() && index.paths.is_empty());
        assert_eq!(index.find("EDITOR.exe", None), index.first());
        assert_eq!(index.find("", Some("APP")), index.first());
        assert!(AppLookup::default().find("unknown", Some("unknown")).is_none());
    }
}
