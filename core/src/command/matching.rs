//! Pure matching for command sources. No command execution or OS queries.

use std::borrow::Cow;

/// App names and other lowercase ASCII input can pass through the command
/// path without allocating a second query. Preserve full-string Unicode rules.
pub fn command_query(query: &str) -> Cow<'_, str> {
    let query = query.trim();
    if query.is_ascii() && !query.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Borrowed(query)
    } else {
        Cow::Owned(query.to_lowercase())
    }
}

/// Common commands need one or two words. Keep room for "time in new york"
/// without limiting longer place names or changing whitespace normalization.
pub fn command_words<'a, 'q>(query: &'q str, slots: &'a mut [&'q str; 4]) -> Cow<'a, [&'q str]> {
    let mut len = 0;
    for word in query.split_whitespace() {
        if len == slots.len() {
            return Cow::Owned(query.split_whitespace().collect());
        }
        slots[len] = word;
        len += 1;
    }
    Cow::Borrowed(&slots[..len])
}

/// The compatibility alias only finds LeanShell's own Settings action.
pub fn local_settings_prefix(query: &str, nightly: bool) -> bool {
    query.chars().nth(2).is_some()
        && ([
            "leanshell settings",
            "lean shell settings",
            "settings",
            "preferences",
            "wisp settings",
        ]
        .iter()
        .any(|keyword| keyword.starts_with(query))
            || nightly && "leanshell nightly settings".starts_with(query))
}

pub fn quit_prefix(query: &str, nightly: bool) -> bool {
    let keywords = if nightly {
        ["quit leanshell nightly", "exit leanshell nightly"]
    } else {
        ["quit leanshell", "exit leanshell"]
    };
    query.chars().nth(2).is_some() && keywords.iter().any(|keyword| keyword.starts_with(query))
}

/// Return the original filter. A lone "w" is still a normal app query.
pub fn window_filter(query: &str) -> Option<&str> {
    let query = query.trim_start();
    query.strip_prefix("w ").or_else(|| query.strip_prefix("W "))
}

pub struct WindowMatcher {
    filter: String,
    scratch: String,
}

impl WindowMatcher {
    pub fn new(filter: &str) -> Self {
        Self {
            filter: filter.trim().to_lowercase(),
            scratch: String::new(),
        }
    }

    pub fn matches(&mut self, title: &str, program: &str) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        self.scratch.clear();
        self.scratch.push_str(title);
        self.scratch.push(' ');
        self.scratch.push_str(program);
        // Reuse capacity for ASCII. For Unicode, use full-string case rules
        // rather than lowercasing one character at a time.
        let unicode;
        let text = if self.scratch.is_ascii() {
            self.scratch.make_ascii_lowercase();
            &self.scratch
        } else {
            unicode = self.scratch.to_lowercase();
            &unicode
        };
        self.filter.split_whitespace().all(|word| text.contains(word))
    }
}

fn folded(value: &str) -> Cow<'_, str> {
    if value.is_ascii() {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(value.to_lowercase())
    }
}

fn starts_with(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))
}

/// Return at most three pages, ranking title prefixes before other matches,
/// then breaking ties by title and link. Page keywords are lowercase.
pub fn settings_pages<'a>(query: &str, pages: &[(&'a str, &str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let query = folded(query.trim());
    if query.chars().nth(2).is_none() {
        return Vec::new();
    }
    let mut best = [None; 3];
    for &(title, keywords, link) in pages {
        let name = folded(title);
        let words = name.split(|c: char| !c.is_alphanumeric()).chain(keywords.split(' '));
        if !query
            .split_whitespace()
            .all(|term| words.clone().any(|word| starts_with(word, term)))
        {
            continue;
        }
        let rank = (!starts_with(&name, &query), title, link);
        if let Some(i) = best.iter().position(|slot| slot.is_none_or(|old| rank < old)) {
            best[i..].rotate_right(1);
            best[i] = Some(rank);
        }
    }
    best.into_iter()
        .flatten()
        .map(|(_, title, link)| (title, link))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_parsing_borrows_short_queries_without_losing_long_names() {
        for input in [
            "",
            "   code  ",
            "Wi-Fi oFf",
            "ΟΣ",
            "İzmir",
            "time in New York",
            "  time\tin   san  luis\u{2003}obispo ",
            "one two three four five six seven",
        ] {
            let query = command_query(input);
            assert_eq!(query.as_ref(), input.trim().to_lowercase());
            let mut slots = [""; 4];
            let words = command_words(&query, &mut slots);
            assert!(words.iter().copied().eq(query.split_whitespace()));
            assert_eq!(matches!(words, Cow::Borrowed(_)), words.len() <= 4);
        }
        assert!(matches!(command_query("  code  "), Cow::Borrowed(_)));
    }

    #[test]
    fn settings_and_exit_prefixes_cover_both_channels() {
        for nightly in [false, true] {
            for q in [
                "lea",
                "lean shell",
                "lean shell sett",
                "leanshell settings",
                "preferences",
                "wisp settings",
            ] {
                assert!(local_settings_prefix(q, nightly));
            }
            for q in ["", "le", "wi", "wisp desk", "steam"] {
                assert!(!local_settings_prefix(q, nightly));
            }
            assert!(quit_prefix("qui", nightly));
            assert!(quit_prefix("exit lea", nightly));
            assert!(!quit_prefix("ex", nightly));
            assert!(!quit_prefix("quit wisp", nightly));
            assert_eq!(local_settings_prefix("leanshell nightly se", nightly), nightly);
            assert_eq!(quit_prefix("exit leanshell n", nightly), nightly);
        }
    }

    #[test]
    fn window_routing_borrows_the_filter_and_requires_a_space() {
        assert_eq!(window_filter(" W Code.EXE"), Some("Code.EXE"));
        assert_eq!(window_filter("w "), Some(""));
        assert_eq!(window_filter("w   doc"), Some("  doc"));
        for text in ["", "w", "wi", "w\tx", "ώ ", "☁"] {
            assert_eq!(window_filter(text), None);
        }
    }

    #[test]
    fn window_matching_keeps_substrings_in_both_fields_and_reuses_the_buffer() {
        let mut matcher = WindowMatcher::new("  dIT\tNoTe ");
        assert!(matcher.matches("Notes", "editor"));
        assert!(!matcher.matches("Book", "editor"));
        assert!(matcher.matches("edit", "Notebook"));
        assert!(WindowMatcher::new("  ").matches("", ""));
        assert!(WindowMatcher::new("ΣΟΣ 日本").matches("ΣΟΣ", "日本語"));
        assert!(WindowMatcher::new("i\u{307}").matches("İ", ""));
    }

    #[test]
    fn page_top_three_use_full_titles_and_links_as_tie_breakers() {
        let pages = [
            ("An app", "", "a"),
            ("Apps", "", "z"),
            ("App sync", "", "d"),
            ("App sync", "", "c"),
            ("About", "app help", "b"),
        ];
        assert_eq!(
            settings_pages(" APP ", &pages),
            [("App sync", "c"), ("App sync", "d"), ("Apps", "z")]
        );
        assert_eq!(settings_pages("app HEL", &pages), [("About", "b")]);
        assert_eq!(settings_pages("sy ap", &pages), [("App sync", "c"), ("App sync", "d")]);
        assert!(settings_pages("ap", &pages).is_empty());
        assert!(settings_pages("ppl", &pages).is_empty());
    }

    #[test]
    fn page_matching_preserves_punctuation_and_unicode_word_boundaries() {
        let pages = [("Écran & écran", "resolution size", "d"), ("カメラ", "camera", "c")];
        assert_eq!(settings_pages("ÉCR", &pages), [("Écran & écran", "d")]);
        assert_eq!(settings_pages("  size\técr ", &pages), [("Écran & écran", "d")]);
        assert_eq!(settings_pages("カメラ", &pages), [("カメラ", "c")]);
        assert!(settings_pages("カメ", &pages).is_empty());
    }
}
