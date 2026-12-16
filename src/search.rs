//! Ranks app, file, calculator, URL, command and web search results.

pub use leanshell_core::search::{Kind, NameMatcher};
use leanshell_core::search::{Searcher as CoreSearcher, as_url, host, recent_apps, url_encode};

use crate::calc;
use crate::commands::Command;
use crate::config::Config;
use crate::files::FileHit;
use crate::history::History;
use crate::indexer::AppEntry;
use crate::util;

/// Shortest query that also searches files when it has no `?` prefix.
const MIN_MIXED_FILE_QUERY: usize = 3;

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
    Command(Command),
    /// Opens the surface at this index in the surface library.
    Surface(usize),
    /// In-panel navigation, never sent to the device worker.
    Panel(&'static str),
    BackToNow,
    /// A row that only shows information, such as "Looking for networks…".
    None,
}

/// What Tab opens on a result, besides its list of actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drill {
    WifiNetworks,
    BluetoothDevices,
    AudioOutputs,
}

impl Drill {
    /// The list's name, shown before the query while it is open.
    pub fn title(self) -> &'static str {
        match self {
            Drill::WifiNetworks => "Networks",
            Drill::BluetoothDevices => "Devices",
            Drill::AudioOutputs => "Output devices",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Drill::WifiNetworks => crate::commands::glyph::WIFI,
            Drill::BluetoothDevices => crate::commands::glyph::BLUETOOTH,
            Drill::AudioOutputs => crate::commands::glyph::SPEAKER,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResultItem {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    /// DirectWrite highlights use UTF-16 `(start, len)` ranges in `title`.
    pub highlights: Vec<(u32, u32)>,
    pub action: Action,
    /// Key into the icon map. Results without an icon show a glyph.
    pub icon: Option<String>,
    /// Segoe Fluent Icons glyph. Without one, the kind's glyph is used.
    pub glyph: Option<&'static str>,
    /// The Enter label. Without one, the kind's verb is used.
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

    /// The Enter label shown beside the selected result.
    pub fn enter_label(&self) -> &'static str {
        self.verb.unwrap_or_else(|| match &self.action {
            Action::None => "",
            Action::Shell { command, .. } if command.is_empty() => "",
            _ => self.kind.verb(),
        })
    }

    /// Shared by Tab, right-click and the hint. Don't allocate an action list
    /// while painting or while the pointer is outside a valid result.
    pub fn has_more(&self) -> bool {
        self.drill.is_some()
            || matches!(
                self.action,
                Action::Surface(_) | Action::Launch { .. } | Action::Command(Command::FocusWindow(_))
            )
            || matches!(&self.action, Action::Shell { command, .. } if !command.is_empty())
            || self.path().is_some()
    }

    /// The list Tab opens: the result's actions. Empty if it has none.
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
            Action::Command(Command::FocusWindow(id)) => {
                actions.push(item("Switch to", self.action.clone()).glyph("\u{E8A7}").verb("Switch"));
                let close = Action::Command(Command::CloseWindow(*id));
                actions.push(
                    item("Close window", close)
                        .glyph(crate::commands::glyph::CLOSE)
                        .verb("Close"),
                );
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

    /// Filesystem path of the result, for "Show in File Explorer" and "Copy path".
    pub fn path(&self) -> Option<&str> {
        match (&self.kind, &self.action) {
            (Kind::App, Action::Launch { path, .. }) => path.as_deref(),
            (Kind::File | Kind::Folder, Action::Open(path)) => Some(path),
            _ => None,
        }
    }
}

/// Which files a query searches, besides its other results.
#[derive(Debug, PartialEq, Eq)]
pub enum FileScope<'a> {
    None,
    /// Files appear after apps.
    Mixed(&'a str),
    /// The query starts with `?`: files only.
    Only(&'a str),
}

impl<'a> FileScope<'a> {
    /// `results` are the query's results without files. A query that already
    /// produced a calculator, URL or command result does not search files.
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

pub struct Searcher {
    core: CoreSearcher,
}

impl Searcher {
    pub fn new() -> Self {
        Self {
            core: CoreSearcher::new(),
        }
    }

    pub fn search(&mut self, query: &str, apps: &[AppEntry], history: &History, config: &Config) -> Vec<ResultItem> {
        let query = query.trim();
        let now = util::now_secs();
        let mut results = Vec::new();

        if query.is_empty() {
            if config.show_recent {
                results.extend(
                    recent_apps(apps, history.as_core(), now, config.max_results)
                        .map(|app| app_result(app, Vec::new())),
                );
            }
            return results;
        }

        // File-only queries get their results from the file search worker.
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
                if command.is_empty() {
                    "Command Prompt"
                } else {
                    "Command Prompt · Tab to run as administrator"
                },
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

        for (app, highlights) in self.core.ranked_apps(query, apps, history.as_core(), now) {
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
}

fn app_result(app: &AppEntry, highlights: Vec<(u32, u32)>) -> ResultItem {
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

/// A new file query invalidates older rows immediately, even if it takes
/// another index pass before a replacement arrives.
pub fn pending_files() -> ResultItem {
    ResultItem::new(Kind::File, "Searching files…", "", Action::None)
}

pub fn file_result(hit: FileHit) -> ResultItem {
    let kind = if hit.is_folder { Kind::Folder } else { Kind::File };
    let mut item = ResultItem::new(kind, hit.name, hit.path.clone(), Action::Open(hit.path));
    item.highlights = hit.highlights;
    item.icon = Some(hit.icon_key);
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use leanshell_core::search::utf16_ranges;
    use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};

    #[test]
    fn pending_file_rows_have_no_open_reveal_or_copy_action() {
        let item = pending_files();
        assert_eq!(item.action, Action::None);
        assert!(item.path().is_none());
        assert!(item.actions().is_empty());
        assert!(!item.has_more());
        assert_eq!(item.enter_label(), "");
    }

    #[test]
    fn secondary_hints_match_available_actions_and_navigation() {
        let cases = [
            (
                Kind::App,
                Action::Launch {
                    id: "app".into(),
                    path: None,
                    admin: false,
                },
            ),
            (
                Kind::Shell,
                Action::Shell {
                    command: String::new(),
                    admin: false,
                },
            ),
            (
                Kind::Shell,
                Action::Shell {
                    command: "test".into(),
                    admin: false,
                },
            ),
            (Kind::Command, Action::Surface(0)),
            (
                Kind::Command,
                Action::Command(Command::FocusWindow(crate::commands::open_windows::WindowId::fixture(
                    1,
                ))),
            ),
            (
                Kind::Command,
                Action::Command(Command::CloseWindow(crate::commands::open_windows::WindowId::fixture(
                    1,
                ))),
            ),
            (Kind::File, Action::Open("note.txt".into())),
            (Kind::Folder, Action::Open("Documents".into())),
            (Kind::Url, Action::Open("https://example.com".into())),
            (Kind::Calc, Action::Copy("4".into())),
            (Kind::Command, Action::Reveal("note.txt".into())),
            (Kind::File, Action::None),
        ];
        for (kind, action) in cases {
            let item = ResultItem::new(kind, "Item", "", action);
            assert_eq!(
                item.has_more(),
                matches!(item.action, Action::Surface(_)) || !item.actions().is_empty(),
                "{item:?}"
            );
        }

        let mut drill = ResultItem::new(Kind::Command, "Networks", "", Action::None);
        drill.drill = Some(Drill::WifiNetworks);
        assert!(drill.has_more());
        let preview = ResultItem::new(Kind::App, "Sample", "", Action::None).verb("Theme");
        assert_eq!(preview.enter_label(), "Theme");
        assert!(!preview.has_more());
    }

    #[test]
    fn empty_command_awaits_input_without_advertising_actions() {
        let mut searcher = Searcher::new();
        for (query, ready) in [(">", false), (">  ", false), ("> test", true)] {
            let rows = searcher.search(query, &[], &History::default(), &Config::default());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].has_more(), ready);
            assert_eq!(rows[0].subtitle.contains("Tab"), ready);
            assert_eq!(!rows[0].enter_label().is_empty(), ready);
        }
    }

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
                .search(query, &apps, &History::default(), &Config::default())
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
        let results = searcher.search("cmd", &apps, &History::default(), &Config::default());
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
        let results = searcher.search("vsc", &apps, &History::default(), &Config::default());
        assert_eq!(results[0].title, "Visual Studio Code");
        assert_eq!(results[0].highlights, vec![(0, 1), (7, 1), (14, 1)]);
        assert_eq!(results.last().unwrap().kind, Kind::Web);

        let apps = [
            app("Visual Studio Code"),
            app("Sound Recorder"),
            app("Command Palette"),
            app("Windows Terminal"),
            app("Notepad"),
            app("Google Chrome"),
            app("Character Map"),
        ];
        let mut titles = |query: &str| -> Vec<String> {
            searcher
                .search(query, &apps, &History::default(), &Config::default())
                .into_iter()
                .filter(|r| r.kind == Kind::App)
                .map(|r| r.title)
                .collect()
        };
        assert_eq!(titles("code"), ["Visual Studio Code"]);
        assert_eq!(titles("note"), ["Notepad"]);
        assert_eq!(titles("pad"), ["Notepad"]);
        assert_eq!(titles("chr"), ["Google Chrome", "Character Map"]);
        assert_eq!(titles("chrme"), ["Google Chrome"]);
    }

    #[test]
    fn chooses_when_queries_search_files() {
        let mut searcher = Searcher::new();
        let (h, c) = (History::default(), Config::default());
        let scope = |q: &'static str, s: &mut Searcher| {
            let results = s.search(q, &[], &h, &c);
            match FileScope::of(q, &results) {
                FileScope::None => "none".to_string(),
                FileScope::Mixed(f) => format!("mixed:{f}"),
                FileScope::Only(f) => format!("only:{f}"),
            }
        };
        assert_eq!(scope("readme", &mut searcher), "mixed:readme");
        assert_eq!(scope("re", &mut searcher), "none");
        assert_eq!(scope("? re", &mut searcher), "only:re");
        assert_eq!(scope("?", &mut searcher), "none");
        assert_eq!(scope("2 + 2", &mut searcher), "none");
        assert_eq!(scope("> dir", &mut searcher), "none");
        assert_eq!(scope("www.example.com", &mut searcher), "none");
        assert!(searcher.search("?resume", &[app("Resume Builder")], &h, &c).is_empty());
    }

    #[test]
    fn matches_fzf_style_operators() {
        let apps = [
            app("Visual Studio Code"),
            app("Windows Terminal"),
            app("Microsoft Edge"),
            app("Edge Dev Tools"),
        ];
        let mut searcher = Searcher::new();
        let mut titles = |query: &str| -> Vec<String> {
            searcher
                .search(query, &apps, &History::default(), &Config::default())
                .into_iter()
                .filter(|r| r.kind == Kind::App)
                .map(|r| r.title)
                .collect()
        };
        assert_eq!(titles("^vis"), ["Visual Studio Code"]);
        assert_eq!(titles("terminal$"), ["Windows Terminal"]);
        assert_eq!(titles("'edge"), ["Microsoft Edge", "Edge Dev Tools"]);
        assert_eq!(titles("'edge !dev"), ["Microsoft Edge"]);
    }

    #[test]
    fn highlights_unicode_app_names() {
        let apps = [app("e\u{301}ab"), app("Café Tools"), app("日本語 Editor")];
        let mut searcher = Searcher::new();
        let (h, c) = (History::default(), Config::default());
        for query in ["b", "ab", "cafe", "tools", "editor", "日本"] {
            searcher.search(query, &apps, &h, &c);
        }
        let results = searcher.search("ab", &apps, &h, &c);
        assert_eq!(results[0].title, "e\u{301}ab");
        assert_eq!(results[0].highlights, vec![(2, 2)]);
    }

    #[test]
    fn handles_calculations_commands_urls_and_empty_queries() {
        let mut searcher = Searcher::new();
        let (h, c) = (History::default(), Config::default());
        assert_eq!(searcher.search("2+2", &[], &h, &c)[0].title, "4");
        assert_eq!(searcher.search("> dir", &[], &h, &c)[0].kind, Kind::Shell);
        assert_eq!(
            searcher.search("www.rust-lang.org", &[], &h, &c)[0].title,
            "https://www.rust-lang.org"
        );
        assert!(searcher.search("", &[app("Notepad")], &h, &c).is_empty());
    }

    #[test]
    fn encodes_urls_extracts_hosts_and_converts_highlights() {
        assert_eq!(url_encode("a b&c"), "a+b%26c");
        assert_eq!(host("https://www.google.com/search?q={query}"), Some("www.google.com"));
        assert_eq!(utf16_ranges("a🎉bc", &[0, 2, 3]), vec![(0, 1), (3, 2)]);
    }

    #[test]
    fn matches_ms_store_and_executable_aliases() {
        let apps = [
            AppEntry {
                name: "Command Prompt".into(),
                aliases: vec!["cmd".into()],
                id: r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe".into(),
                path: Some(r"C:\WINDOWS\system32\cmd.exe".into()),
            },
            AppEntry {
                name: "Calculator".into(),
                aliases: vec!["calc".into(), "windowscalculator".into()],
                id: "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(),
                path: None,
            },
        ];
        let mut searcher = Searcher::new();
        let (h, c) = (History::default(), Config::default());
        let res = searcher.search("cmd", &apps, &h, &c);
        assert!(res.iter().any(|r| r.title == "Command Prompt"));
        let res = searcher.search("calc", &apps, &h, &c);
        assert!(res.iter().any(|r| r.title == "Calculator"));
    }
}
