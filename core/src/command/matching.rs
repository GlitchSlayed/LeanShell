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

/// One query shared by a panel or city list. Do not lowercase every ASCII
/// candidate into a temporary String on every keystroke. Non-ASCII labels
/// still use full-string rules, including context-dependent final sigma.
pub struct TextFilter<'a>(Cow<'a, str>);

impl<'a> TextFilter<'a> {
    pub fn new(input: &'a str) -> Self {
        Self(command_query(input))
    }

    pub fn has_chars(&self, count: usize) -> bool {
        count == 0 || self.0.chars().nth(count - 1).is_some()
    }

    pub fn prefix_of(&self, label: &str) -> bool {
        let needle = self.0.as_ref();
        if let Some(head) = label.get(..needle.len())
            && head.is_ascii()
        {
            return head.eq_ignore_ascii_case(needle);
        }
        !label.is_ascii() && label.to_lowercase().starts_with(needle)
    }

    pub fn occurs_in(&self, label: &str) -> bool {
        if self.0.is_empty() {
            return true;
        }
        if !label.is_ascii() {
            return label.to_lowercase().contains(self.0.as_ref());
        }
        let bytes = self.0.as_bytes();
        if bytes.len() > label.len() {
            return false;
        }
        // Bound the work per window for long pasted queries and custom
        // panel descriptions; fall back to the standard substring search.
        if bytes.len() > 32 {
            return label.to_ascii_lowercase().contains(self.0.as_ref());
        }
        label
            .as_bytes()
            .windows(bytes.len())
            .any(|head| head.eq_ignore_ascii_case(bytes))
    }
}

/// Stable sorting callers compare priority and signal before display names.
pub fn compare_labels(a: &str, b: &str) -> std::cmp::Ordering {
    let lower = |b: u8| b.to_ascii_lowercase();
    folded(a).bytes().map(lower).cmp(folded(b).bytes().map(lower))
}

/// Select one matching name per zone, taking localized aliases first. Keep
/// just the shortest three names by UTF-8 length, ties in original zone order.
pub fn city_matches<'a, Z>(zones: &'a [Z], query: &str, aliases: impl Fn(&Z) -> &[String]) -> Vec<(&'a Z, &'a str)> {
    let query = TextFilter::new(query);
    if !query.has_chars(2) {
        return Vec::new();
    }
    let mut best: [Option<(&Z, &str)>; 3] = [None; 3];
    for zone in zones {
        if let Some(city) = aliases(zone).iter().find(|name| query.prefix_of(name))
            && let Some(place) = best
                .iter()
                .position(|slot| slot.is_none_or(|(_, name)| city.len() < name.len()))
        {
            best[place..].rotate_right(1);
            best[place] = Some((zone, city));
        }
    }
    best.into_iter().flatten().collect()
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
    fn text_filters_and_ordering_agree_with_whole_lowercase_strings() {
        let labels = [
            "",
            "A",
            "Settings",
            "SettiNGS",
            " BATTERY ",
            "Wi-Fi",
            "Σ",
            "ΟΣ",
            "ΟΣΑ",
            "ος",
            "οσ",
            "Kelvin",
            "kelvin",
            "İzmir",
            "i\u{307}z",
            "San José",
            "Jose",
            "🎧 Montréal",
            "東京",
        ];
        for input in labels {
            let query = TextFilter::new(input);
            let needle = input.trim().to_lowercase();
            for n in 0..=4 {
                assert_eq!(query.has_chars(n), needle.chars().count() >= n);
            }
            for label in labels {
                let lower = label.to_lowercase();
                assert_eq!(
                    query.prefix_of(label),
                    lower.starts_with(&needle),
                    "{input:?} against {label:?}"
                );
                assert_eq!(
                    query.occurs_in(label),
                    lower.contains(&needle),
                    "{input:?} in {label:?}"
                );
                assert_eq!(compare_labels(input, label), input.to_lowercase().cmp(&lower));
            }
        }
    }

    #[test]
    fn long_filters_keep_substring_matching_across_the_fast_path_limit() {
        let label = format!("{}Bé", "A".repeat(4096));
        for bytes in [1, 31, 32, 33, 4095, 4096, 4097, 8192] {
            let input = format!("{}b", "a".repeat(bytes - 1));
            let filter = TextFilter::new(&input);
            for text in [&label[..4097], &label] {
                assert_eq!(filter.occurs_in(text), text.to_lowercase().contains(&input));
            }
        }
    }

    #[test]
    fn city_results_keep_local_spelling_and_ties_at_the_cutoff() {
        let zones = [
            vec!["Rome (local)", "Rome"],
            vec!["Roan"],
            vec!["Roma"],
            vec!["Rosa"],
            vec!["Rose"],
            vec!["Rot"],
            vec!["Rome"],
        ]
        .map(|names| names.into_iter().map(str::to_owned).collect::<Vec<_>>());
        let names = |query: &str| {
            city_matches(&zones, query, Vec::as_slice)
                .into_iter()
                .map(|(_, label)| label)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("  Ro "), ["Rot", "Roan", "Roma"]);
        assert_eq!(names("rome"), ["Rome", "Rome (local)"]);
        assert!(names(" r ").is_empty());
    }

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
