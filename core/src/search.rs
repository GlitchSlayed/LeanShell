//! Search grammar, matching, ranking, and query parsing.

mod rows;
pub use rows::SearchRows;

use std::cmp::Reverse;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as MatcherConfig, Matcher, Utf32Str};

use crate::calc;
use crate::command::SystemCommand;
use crate::config::Config;
use crate::glyphs;
use crate::history::History;
use crate::model::{AppEntry, FileHit};

const MAX_APP_RESULTS: usize = 40;
/// Shortest query that also searches files when it has no `?` prefix.
const MIN_MIXED_FILE_QUERY: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    App,
    File,
    Folder,
    Calc,
    Url,
    Shell,
    Web,
    Command,
}

impl Kind {
    pub fn verb(self) -> &'static str {
        match self {
            Kind::App | Kind::File | Kind::Folder | Kind::Url => "Open",
            Kind::Calc => "Copy",
            Kind::Shell => "Run",
            Kind::Web => "Search",
            Kind::Command => "Run",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Launch {
        id: String,
        path: Option<String>,
        admin: bool,
    },
    Copy(String),
    Open(String),
    Shell {
        command: String,
        admin: bool,
    },
    Reveal(String),
    Command(SystemCommand),
    Surface(usize),
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drill {
    WifiNetworks,
    BluetoothDevices,
    AudioOutputs,
}

impl Drill {
    pub fn title(self) -> &'static str {
        match self {
            Drill::WifiNetworks => "Networks",
            Drill::BluetoothDevices => "Devices",
            Drill::AudioOutputs => "Output devices",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Drill::WifiNetworks => glyphs::WIFI,
            Drill::BluetoothDevices => glyphs::BLUETOOTH,
            Drill::AudioOutputs => glyphs::SPEAKER,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResultItem {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    pub highlights: Vec<(u32, u32)>,
    pub action: Action,
    pub icon: Option<String>,
    pub glyph: Option<&'static str>,
    pub verb: Option<&'static str>,
    pub drill: Option<Drill>,
}

impl ResultItem {
    pub fn new(kind: Kind, title: impl Into<String>, subtitle: impl Into<String>, action: Action) -> Self {
        ResultItem {
            kind,
            title: title.into(),
            subtitle: subtitle.into(),
            highlights: Vec::new(),
            action,
            icon: None,
            glyph: None,
            verb: None,
            drill: None,
        }
    }

    pub fn glyph(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }

    pub fn verb(mut self, verb: &'static str) -> Self {
        self.verb = Some(verb);
        self
    }

    pub fn enter_label(&self) -> &'static str {
        self.verb.unwrap_or(self.kind.verb())
    }

    pub fn actions(&self) -> Vec<ResultItem> {
        let mut actions = Vec::new();
        let item = |title: &str, action: Action| ResultItem::new(self.kind, title, self.title.clone(), action);
        match &self.action {
            Action::Launch { id, path, .. } => {
                actions.push(item("Open", self.action.clone()).glyph("\u{E8A7}").verb("Open"));
                let admin = Action::Launch {
                    id: id.clone(),
                    path: path.clone(),
                    admin: true,
                };
                actions.push(item("Run as administrator", admin).glyph("\u{E7EF}").verb("Run"));
            }
            Action::Shell { command, .. } if !command.is_empty() => {
                actions.push(item("Run", self.action.clone()).glyph("\u{E756}").verb("Run"));
                let admin = Action::Shell {
                    command: command.clone(),
                    admin: true,
                };
                actions.push(item("Run as administrator", admin).glyph("\u{E7EF}").verb("Run"));
            }
            Action::Command(SystemCommand::FocusWindow(hwnd)) => {
                actions.push(item("Switch to", self.action.clone()).glyph("\u{E8A7}").verb("Switch"));
                let close = Action::Command(SystemCommand::CloseWindow(*hwnd));
                actions.push(item("Close window", close).glyph(glyphs::CLOSE).verb("Close"));
            }
            Action::Open(_) if self.path().is_some() => {
                actions.push(item("Open", self.action.clone()).glyph("\u{E8A7}").verb("Open"));
            }
            _ => {}
        }
        if let Some(path) = self.path() {
            let reveal = Action::Reveal(path.into());
            actions.push(item("Open file location", reveal).glyph("\u{E838}").verb("Open"));
            actions.push(
                item("Copy path", Action::Copy(path.into()))
                    .glyph("\u{E8C8}")
                    .verb("Copy"),
            );
        }
        actions
    }

    pub fn path(&self) -> Option<&str> {
        match (&self.kind, &self.action) {
            (Kind::App, Action::Launch { path, .. }) => path.as_deref(),
            (Kind::File | Kind::Folder, Action::Open(path)) => Some(path),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileScope<'a> {
    None,
    Mixed(&'a str),
    Only(&'a str),
}

impl<'a> FileScope<'a> {
    pub fn of(query: &'a str, results: &[ResultItem]) -> FileScope<'a> {
        let query = query.trim();
        if let Some(rest) = query.strip_prefix('?') {
            let rest = rest.trim();
            return if rest.is_empty() {
                FileScope::None
            } else {
                FileScope::Only(rest)
            };
        }
        let special = results
            .iter()
            .any(|r| matches!(r.kind, Kind::Calc | Kind::Url | Kind::Shell));
        if special || query.chars().count() < MIN_MIXED_FILE_QUERY {
            FileScope::None
        } else {
            FileScope::Mixed(query)
        }
    }
}

/// Stable descending selection for a small result list. Equal keys retain catalogue
/// order. Only construct a row (paths, icon keys, UTF-16 ranges) if it enters the list.
pub(crate) struct TopMatches<K, V> {
    entries: Vec<(K, V)>,
    limit: usize,
}

impl<K: Ord, V> TopMatches<K, V> {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            entries: Vec::new(),
            limit,
        }
    }

    /// The threshold only rises. A cheap optimistic score can reject a
    /// candidate before we walk a path or build its display data.
    pub(crate) fn would_accept(&self, key: &K) -> bool {
        self.entries.len() < self.limit || self.entries.last().is_some_and(|(last, _)| last < key)
    }

    pub(crate) fn consider(&mut self, key: K, build: impl FnOnce() -> V) {
        if !self.would_accept(&key) {
            return;
        }
        if self.entries.len() == self.limit {
            self.entries.pop();
        } else if self.entries.is_empty() {
            // One bounded allocation on the first hit; no scratch list for a miss.
            self.entries.reserve_exact(self.limit.min(MAX_APP_RESULTS));
        }
        let pos = self.entries.partition_point(|(k, _)| *k >= key);
        self.entries.insert(pos, (key, build()));
    }

    pub(crate) fn into_values(self) -> impl Iterator<Item = V> {
        self.entries.into_iter().map(|(_, value)| value)
    }
}

pub struct NameMatcher {
    matcher: Matcher,
    buf: Vec<char>,
    indices: Vec<u32>,
}

impl Default for NameMatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl NameMatcher {
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            buf: Vec::new(),
            indices: Vec::new(),
        }
    }

    /// Scores `text` against `pattern`. Returns `None` for no match or a
    /// scattered match; otherwise the score and the UTF-16 highlight ranges.
    pub fn score(&mut self, pattern: &Pattern, text: &str) -> Option<(u32, Vec<(u32, u32)>)> {
        self.score_words(pattern, text, 1)
    }

    /// Like [`NameMatcher::score`], but each of `words` query words may match
    /// inside a word once, as file names often hide words mid-word
    /// (`2024 report` in `Q32024_bugreporting.pdf`).
    pub fn score_words(&mut self, pattern: &Pattern, text: &str, words: usize) -> Option<(u32, Vec<(u32, u32)>)> {
        let (score, indices) = self.score_indices(pattern, text, words)?;
        Some((score, utf16_ranges(text, indices)))
    }

    pub(crate) fn score_indices(&mut self, pattern: &Pattern, text: &str, words: usize) -> Option<(u32, &[u32])> {
        let score = self.match_indices(pattern, text, words)?;
        Some((score, &self.indices))
    }

    /// Retain the winning indices in scratch space; the caller can skip the
    /// UTF-16 conversion entirely for aliases and off-screen candidates.
    fn match_indices(&mut self, pattern: &Pattern, text: &str, words: usize) -> Option<u32> {
        self.indices.clear();
        let chars = haystack(text, &mut self.buf);
        let score = pattern.indices(chars, &mut self.matcher, &mut self.indices)?;
        self.indices.sort_unstable();
        self.indices.dedup();
        clean_runs(chars, &self.indices, words.max(1)).then_some(score)
    }
}

pub struct Searcher {
    names: NameMatcher,
}

impl Default for Searcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Searcher {
    pub fn new() -> Self {
        Self {
            names: NameMatcher::new(),
        }
    }

    pub fn search(
        &mut self,
        query: &str,
        apps: &[AppEntry],
        history: &History,
        config: &Config,
        now: u64,
    ) -> Vec<ResultItem> {
        let query = query.trim();
        let mut results = Vec::new();

        if query.is_empty() {
            if config.show_recent {
                results
                    .extend(recent_apps(apps, history, now, config.max_results).map(|app| app_result(app, Vec::new())));
            }
            return results;
        }

        if query.starts_with('?') {
            return results;
        }

        if let Some(command) = query.strip_prefix('>') {
            let command = command.trim();
            results.push(ResultItem::new(
                Kind::Shell,
                if command.is_empty() {
                    "Type a command to run"
                } else {
                    command
                },
                "Command Prompt · Tab to run as administrator",
                Action::Shell {
                    command: command.into(),
                    admin: false,
                },
            ));
            return results;
        }

        if let Some(value) = calc::evaluate(query) {
            let text = calc::format(value);
            results.push(ResultItem::new(
                Kind::Calc,
                text.clone(),
                format!("{query} · Enter to copy"),
                Action::Copy(text),
            ));
        }

        if let Some(url) = as_url(query) {
            results.push(ResultItem::new(
                Kind::Url,
                url.clone(),
                "Open in browser",
                Action::Open(url),
            ));
        }

        for (app, highlights) in self.ranked_apps(query, apps, history, now) {
            results.push(app_result(app, highlights));
        }

        results.push(ResultItem::new(
            Kind::Web,
            format!("Search the web for \u{201C}{query}\u{201D}"),
            host(&config.search_url).unwrap_or("Web search"),
            Action::Open(config.search_url.replace("{query}", &url_encode(query))),
        ));
        results
    }

    /// Rank once for both the portable model and native Windows actions.
    /// The caller only constructs its own result type for the visible candidates.
    pub fn ranked_apps<'a>(
        &mut self,
        query: &str,
        apps: &'a [AppEntry],
        history: &History,
        now: u64,
    ) -> impl Iterator<Item = (&'a AppEntry, Vec<(u32, u32)>)> {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let lower = query.to_lowercase();
        let mut scored = TopMatches::new(MAX_APP_RESULTS.min(apps.len()));
        for app in apps {
            // Alias matches are literal prefixes only, and never highlight the
            // display name. Score names last so their indices survive until admission.
            let alias = app
                .aliases
                .iter()
                .filter(|alias| alias.starts_with(&lower))
                .filter_map(|alias| {
                    self.names
                        .match_indices(&pattern, alias, 1)
                        .map(|score| (alias == &lower, score + 40))
                })
                .max();
            let name = self.names.match_indices(&pattern, &app.name, 1).map(|score| {
                let (exact, prefix) = literal_match(&app.name, &lower);
                (exact, score + if prefix { 40 } else { 0 })
            });
            let Some((exact, score)) = name.max(alias) else {
                continue;
            };
            let key = (exact, score + history.boost(&app.id, now), Reverse(app.name.len()));
            scored.consider(key, || {
                // Names win ties with aliases, including their highlights.
                let highlights = if name >= alias {
                    utf16_ranges(&app.name, &self.names.indices)
                } else {
                    Vec::new()
                };
                (app, highlights)
            });
        }
        scored.into_values()
    }
}

fn literal_match(name: &str, lower: &str) -> (bool, bool) {
    if name.is_ascii() {
        let prefix = name
            .as_bytes()
            .get(..lower.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(lower.as_bytes()));
        (prefix && name.len() == lower.len(), prefix)
    } else {
        // Preserve full-string Unicode case mapping, including contextual final sigma.
        let folded = name.to_lowercase();
        (folded == lower, folded.starts_with(lower))
    }
}

pub fn recent_apps<'a>(
    apps: &'a [AppEntry],
    history: &History,
    now: u64,
    limit: usize,
) -> impl Iterator<Item = &'a AppEntry> {
    let mut recent = TopMatches::new(limit.min(apps.len()));
    for app in apps {
        let boost = history.boost(&app.id, now);
        if boost > 0 {
            recent.consider(boost, || app);
        }
    }
    recent.into_values()
}

pub fn app_result(app: &AppEntry, highlights: Vec<(u32, u32)>) -> ResultItem {
    let mut item = ResultItem::new(
        Kind::App,
        app.name.clone(),
        app.path.clone().unwrap_or_else(|| "App".into()),
        Action::Launch {
            id: app.id.clone(),
            path: app.path.clone(),
            admin: false,
        },
    );
    item.highlights = highlights;
    item.icon = Some(app.id.clone());
    item
}

pub fn file_result(hit: FileHit) -> ResultItem {
    let kind = if hit.is_folder { Kind::Folder } else { Kind::File };
    let mut item = ResultItem::new(kind, hit.name, hit.path.clone(), Action::Open(hit.path));
    item.highlights = hit.highlights;
    item.icon = Some(hit.icon_key);
    item
}

/// Match by Unicode scalar, not grapheme: DirectWrite offsets are computed from these same scalars.
fn haystack<'a>(text: &'a str, buf: &'a mut Vec<char>) -> Utf32Str<'a> {
    if text.is_ascii() {
        Utf32Str::Ascii(text.as_bytes())
    } else {
        buf.clear();
        buf.extend(text.chars());
        Utf32Str::Unicode(buf)
    }
}

pub fn is_clean_match(text: &str, char_indices: &[u32]) -> bool {
    clean_runs(haystack(text, &mut Vec::new()), char_indices, 1)
}

/// Indices are sorted and distinct. Use the matcher's existing buffer instead
/// of allocating and walking another Vec<char> for every candidate.
fn clean_runs(chars: Utf32Str<'_>, char_indices: &[u32], allowed: usize) -> bool {
    let mut previous = None;
    let mut runs = 0;
    for &i in char_indices {
        if i as usize >= chars.len() {
            return false;
        }
        if i > 0 && previous != Some(i - 1) {
            let before = chars.get(i - 1);
            if before.is_alphanumeric() && !(before.is_lowercase() && chars.get(i).is_uppercase()) {
                runs += 1;
                if runs > allowed {
                    return false;
                }
            }
        }
        previous = Some(i);
    }
    true
}

pub fn utf16_ranges(text: &str, char_indices: &[u32]) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut wanted = char_indices.iter().peekable();
    let mut offset = 0u32;
    for (i, c) in text.chars().enumerate() {
        if wanted.peek().is_none() {
            break;
        }
        let len = c.len_utf16() as u32;
        if wanted.next_if(|&&w| w as usize == i).is_some() {
            match ranges.last_mut() {
                Some((start, l)) if *start + *l == offset => *l += len,
                _ => ranges.push((offset, len)),
            }
        }
        offset += len;
    }
    ranges
}

pub fn as_url(query: &str) -> Option<String> {
    if query.contains(char::is_whitespace) {
        return None;
    }
    let lower = query.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(query.into())
    } else if lower.starts_with("www.") && query.len() > 4 {
        Some(format!("https://{query}"))
    } else {
        None
    }
}

pub fn host(url: &str) -> Option<&str> {
    let rest = url.split("://").nth(1)?;
    rest.split(['/', '?']).next()
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_allow_one_mid_word_match_per_word() {
        let mut matcher = NameMatcher::new();
        let pattern = Pattern::parse("2024 report", CaseMatching::Ignore, Normalization::Smart);
        assert!(matcher.score(&pattern, "Q32024_bugreporting.pdf").is_none());
        assert!(matcher.score_words(&pattern, "Q32024_bugreporting.pdf", 2).is_some());
        let scattered = Pattern::parse("rpt", CaseMatching::Ignore, Normalization::Smart);
        assert!(matcher.score_words(&scattered, "bugreporting.pdf", 1).is_none());
    }

    fn app(name: &str) -> AppEntry {
        AppEntry {
            aliases: Vec::new(),
            name: name.into(),
            id: name.into(),
            path: None,
        }
    }

    #[test]
    fn bounded_selection_matches_a_stable_full_sort_and_skips_losing_rows() {
        let mut seed = 7_u32;
        for limit in [0, 1, 2, 8, 20, 40, 80, 4096] {
            let mut all = Vec::new();
            let mut top = TopMatches::new(limit);
            for index in 0..2000 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let key = (seed % 3, (seed >> 8) % 15, Reverse((seed >> 16) % 8));
                all.push((key, index));
                top.consider(key, || index);
                assert!(top.entries.len() <= limit);
            }
            all.sort_by_key(|(k, _)| Reverse(*k));
            assert_eq!(top.entries, all[..limit.min(all.len())]);
        }
        let mut best = TopMatches::new(1);
        best.consider(8, || 1);
        best.consider(8, || panic!("equal score cannot displace the first row"));
        best.consider(7, || panic!("unseen results must not allocate display data"));
    }

    #[test]
    fn clean_runs_respects_unicode_boundaries_and_invalid_offsets() {
        assert!(is_clean_match("7-Zip", &[0, 2]));
        assert!(is_clean_match("aÉcole Καφές", &[1, 7]));
        assert!(is_clean_match("VisualStudioCode", &[0, 6, 12]));
        assert!(!is_clean_match("Recorder", &[1, 4]));
        assert!(!is_clean_match("a", &[u32::MAX]));
        assert!(!is_clean_match("", &[0]));
        assert!(is_clean_match("", &[]));
        assert_eq!(literal_match("ΟΣ", "ος"), (true, true));
        assert_eq!(literal_match("İstanbul", "i\u{307}"), (false, true));
    }

    #[test]
    fn keeps_first_forty_in_tie_order_even_when_late_matches_win() {
        let mut apps: Vec<_> = (0..200)
            .map(|i| AppEntry {
                id: format!("tie-{i}"),
                ..app("Code Tool")
            })
            .collect();
        apps.push(app("Code"));
        apps.push(AppEntry {
            aliases: vec!["code".into()],
            ..app("Editor")
        });
        let mut history = History::default();
        history.record("tie-199", 1000);
        let mut searcher = Searcher::new();
        let ranked: Vec<_> = searcher.ranked_apps("code", &apps, &history, 1000).collect();
        assert_eq!(ranked.len(), MAX_APP_RESULTS);
        assert_eq!(ranked[0].0.id, "Code");
        assert_eq!(ranked[0].1, [(0, 4)]);
        assert_eq!(ranked[1].0.id, "Editor");
        assert!(ranked[1].1.is_empty());
        assert_eq!(ranked[2].0.id, "tie-199");
        for (i, (entry, _)) in ranked[3..].iter().enumerate() {
            assert_eq!(entry.id, format!("tie-{i}"));
        }
    }

    #[test]
    fn recent_history_respects_limit_and_input_order_for_equal_boosts() {
        let apps = [app("Zebra"), app("Mail"), app("Clock"), app("Unseen")];
        let mut history = History::default();
        for entry in &apps[..3] {
            history.record(&entry.id, 42);
        }
        history.record("Clock", 42);
        assert_eq!(recent_apps(&apps, &history, 42, 0).count(), 0);
        let titles = |n| {
            recent_apps(&apps, &history, 42, n)
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(2), ["Clock", "Zebra"]);
        assert_eq!(titles(10), ["Clock", "Zebra", "Mail"]);
    }

    #[test]
    fn retains_name_highlights_on_alias_ties_and_handles_non_bmp_prefixes() {
        let apps = [
            AppEntry {
                aliases: vec!["code".into()],
                ..app("Code")
            },
            app("🎥 Capture"),
            app("e\u{301}ab"),
            app("Café Tools"),
            app("日本語 Editor"),
        ];
        let mut searcher = Searcher::new();
        let mut first = |query| {
            let result = searcher.search(query, &apps, &History::default(), &Config::default(), 0);
            result[0].highlights.clone()
        };
        assert_eq!(first("CODE"), [(0, 4)]);
        assert_eq!(first("capture"), [(3, 7)]);
        assert_eq!(first("ab"), [(2, 2)]);
        assert_eq!(first("cafe"), [(0, 4)]);
        assert_eq!(first("editor"), [(4, 6)]);
    }

    #[test]
    fn ranks_literal_aliases_without_path_or_extension_noise() {
        let mut cmd = app("Ukazni Poziv");
        cmd.aliases = vec!["cmd".into()];
        let mut task = app("Upravitelj opravil");
        task.aliases = vec!["taskmgr".into()];
        let mut calc = app("Racunalo");
        calc.aliases = vec!["calc".into()];
        let apps = [app("cmd helper"), cmd, task, calc];
        let mut searcher = Searcher::new();
        let mut titles = |query: &str| -> Vec<String> {
            searcher
                .search(query, &apps, &History::default(), &Config::default(), 0)
                .into_iter()
                .filter(|r| r.kind == Kind::App)
                .map(|r| r.title)
                .collect()
        };
        assert_eq!(titles("CMD")[0], "Ukazni Poziv");
        assert_eq!(titles("task"), ["Upravitelj opravil"]);
        assert_eq!(titles("mgr"), Vec::<String>::new());
        assert_eq!(titles("exe"), Vec::<String>::new());
        assert_eq!(titles("system32"), Vec::<String>::new());
        assert!(!titles("c").contains(&"Upravitelj opravil".into()));
        let results = searcher.search("cmd", &apps, &History::default(), &Config::default(), 0);
        assert!(results[0].highlights.is_empty());
    }

    #[test]
    fn ranks_and_highlights_apps() {
        let apps = [
            app("Visual Studio Code"),
            app("Notepad"),
            app("Visual Studio Installer"),
        ];
        let mut searcher = Searcher::new();
        let results = searcher.search("vsc", &apps, &History::default(), &Config::default(), 0);
        assert_eq!(results[0].title, "Visual Studio Code");
        assert_eq!(results[0].highlights, vec![(0, 1), (7, 1), (14, 1)]);
        assert_eq!(results.last().unwrap().kind, Kind::Web);
    }

    #[test]
    fn test_urls_and_calculations() {
        assert_eq!(as_url("https://github.com"), Some("https://github.com".into()));
        assert_eq!(as_url("www.rust-lang.org"), Some("https://www.rust-lang.org".into()));
        assert_eq!(as_url("not a url"), None);
    }
}
