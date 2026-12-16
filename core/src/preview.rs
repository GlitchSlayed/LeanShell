//! Safe preview boundary: pure command routing and a display-only sample catalogue.
//! Preview never receives a path to a real index, history, settings, or executable.

use std::ffi::OsStr;

use crate::search::Kind;
use crate::{AppEntry, Config, History, Searcher};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Startup {
    Normal,
    Preview,
    InvalidPreview,
}

/// Call before normal CLI dispatch. Mixed arguments must never turn an attempted
/// preview into a shell registration, updater launch, or existing-instance command.
pub fn startup(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Startup {
    let mut count = 0;
    let mut preview = false;
    for arg in args {
        count += 1;
        let bytes = arg.as_ref().as_encoded_bytes().trim_ascii();
        if bytes.eq_ignore_ascii_case(b"--preview") {
            preview = true;
        } else if [b"--prev".as_slice(), b"-prev", b"/prev"]
            .iter()
            .any(|p| bytes.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p)))
        {
            return Startup::InvalidPreview;
        }
    }
    match (preview, count) {
        (false, _) => Startup::Normal,
        (true, 1) => Startup::Preview,
        _ => Startup::InvalidPreview,
    }
}

pub const ROWS: usize = 6;
const SAMPLES: [(&str, &str); ROWS] = [
    ("Visual Studio Code", "code"),
    ("Calculator", "calc"),
    ("Windows Terminal", "wt"),
    ("Notepad", "notepad"),
    ("Café Notes", "cafe"),
    ("Paint", "mspaint"),
];

/// A mixer sample contains only the values needed to draw it. In particular,
/// there is no audio endpoint, process ID or command to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleLevel {
    pub value: u32,
    pub muted: bool,
}

#[derive(Clone, Copy)]
pub enum LevelChange {
    Set(u32),
    Shift(i8),
    Toggle,
}

impl SampleLevel {
    pub fn change(&mut self, change: LevelChange) -> bool {
        let before = *self;
        match change {
            LevelChange::Toggle => self.muted = !self.muted,
            LevelChange::Set(percent) => {
                self.value = percent.min(100);
                self.muted = false;
            }
            LevelChange::Shift(step) => {
                self.value = self.value.saturating_add_signed(i32::from(step)).min(100);
                self.muted = false;
            }
        }
        *self != before
    }
}

/// No launch target, command, copy payload, or action can leave this module.
#[derive(Debug)]
pub struct Row {
    pub title: String,
    pub subtitle: &'static str,
    pub highlights: Vec<(u32, u32)>,
    pub calculation: bool,
}

impl Row {
    fn example(title: String, highlights: Vec<(u32, u32)>) -> Self {
        Self {
            title,
            subtitle: "Sample app · Nothing will launch",
            highlights,
            calculation: false,
        }
    }
}

pub struct Catalogue {
    searcher: Searcher,
    apps: Vec<AppEntry>,
    history: History,
    config: Config,
}

impl Default for Catalogue {
    fn default() -> Self {
        Self {
            searcher: Searcher::new(),
            apps: SAMPLES
                .iter()
                .map(|&(name, alias)| AppEntry {
                    name: name.into(),
                    id: name.into(),
                    aliases: vec![alias.into()],
                    path: None,
                })
                .collect(),
            history: History::default(),
            config: Config::default(),
        }
    }
}

impl Catalogue {
    pub fn rows(&mut self, query: &str) -> Vec<Row> {
        if query.trim().is_empty() {
            return self
                .apps
                .iter()
                .map(|app| Row::example(app.name.clone(), Vec::new()))
                .collect();
        }
        let mut rows: Vec<_> = self
            .searcher
            .search(query, &self.apps, &self.history, &self.config, 0)
            .into_iter()
            .filter_map(|item| match item.kind {
                Kind::App => Some(Row::example(item.title, item.highlights)),
                Kind::Calc => Some(Row {
                    title: item.title,
                    subtitle: "Local calculation · Clipboard unchanged",
                    highlights: Vec::new(),
                    calculation: true,
                }),
                _ => None,
            })
            .take(ROWS)
            .collect();
        if rows.is_empty() {
            rows.push(Row {
                title: "No sample matches".into(),
                subtitle: "Try vsc, café or 2+2 · Files, commands and web search are off",
                highlights: Vec::new(),
                calculation: false,
            });
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_levels_clamp_and_mute_without_losing_the_previous_level() {
        for value in 0..=100 {
            for muted in [false, true] {
                let mut level = SampleLevel { value, muted };
                let before = level;
                assert!(level.change(LevelChange::Toggle));
                assert_eq!(level.value, value);
                assert!(level.change(LevelChange::Toggle));
                assert_eq!(level, before);
                for step in i8::MIN..=i8::MAX {
                    let mut next = level;
                    let changed = next.change(LevelChange::Shift(step));
                    assert_eq!(next.value, (i64::from(value) + i64::from(step)).clamp(0, 100) as u32);
                    assert!(!next.muted);
                    assert_eq!(changed, level != next);
                }
                level.change(LevelChange::Set(u32::MAX));
                assert_eq!(
                    level,
                    SampleLevel {
                        value: 100,
                        muted: false
                    }
                );
                assert!(!level.change(LevelChange::Set(100)));
            }
        }
    }

    #[test]
    fn keeps_existing_dispatch_for_non_preview_args() {
        assert_eq!(startup(std::iter::empty::<&str>()), Startup::Normal);
        for flag in ["--show", "--restore-shell", "--diagnose", "--quit"] {
            assert_eq!(startup([flag]), Startup::Normal);
        }
    }

    #[test]
    fn preview_is_exclusive_and_malformed_invocations_fail_closed() {
        for flag in ["--preview", "--PREVIEW", "--PreView", " --preview "] {
            assert_eq!(startup([flag]), Startup::Preview);
        }
        for flag in [
            "--register-shell",
            "--unregister-shell",
            "--restore-shell",
            "--neuter-hosts",
            "--update",
            "--quit",
            "--taskbar-watchdog",
            "--preview",
            "anything",
        ] {
            assert_eq!(startup(["--preview", flag]), Startup::InvalidPreview);
            assert_eq!(startup([flag, "--PREVIEW"]), Startup::InvalidPreview);
        }
        for flag in [
            "--preview=true",
            "--preview-test",
            "/preview",
            "-preview",
            "--preveiw",
            "--prev",
        ] {
            assert_eq!(startup([flag]), Startup::InvalidPreview);
        }
    }

    #[test]
    fn sample_search_uses_real_aliases_unicode_highlights_and_calculator() {
        let mut catalogue = Catalogue::default();
        assert_eq!(catalogue.rows(" ").len(), ROWS);
        assert_eq!(catalogue.rows("wt")[0].title, "Windows Terminal");
        assert_eq!(catalogue.rows("vsc")[0].highlights, [(0, 1), (7, 1), (14, 1)]);
        assert_eq!(catalogue.rows("café")[0].title, "Café Notes");
        let rows = catalogue.rows("2+2");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].calculation);
        assert_eq!(rows[0].title, "4");
    }

    #[test]
    fn unsupported_sources_never_produce_actions_or_echo_sensitive_queries() {
        let mut catalogue = Catalogue::default();
        for query in ["> whoami", "? personal.txt", "https://example.org", "no-match-12345"] {
            let rows = catalogue.rows(query);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].title, "No sample matches");
            assert!(!rows[0].calculation);
        }
    }
}
