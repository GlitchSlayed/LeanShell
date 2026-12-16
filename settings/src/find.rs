//! Local, navigation-only index. Never search live configuration values,
//! file paths, launch history or downloaded update messages.

use super::Page;
use leanshell_core::{editor::Editor, viewport::Viewport};

#[derive(Clone, Copy, Debug)]
pub(super) struct Entry {
    pub page: Page,
    pub label: &'static str,
    pub key: &'static str,
    words: &'static str,
}

const fn row(page: Page, label: &'static str, key: &'static str, words: &'static str) -> Entry {
    Entry {
        page,
        label,
        key,
        words,
    }
}

#[rustfmt::skip]
pub(super) const ENTRIES: &[Entry] = &[
    row(Page::General,"Start with Windows","autostart","startup login launch sign in"),
    row(Page::General,"Exclusive Windows Shell","shell_registration","replace explorer register restore undo"),
    row(Page::General,"Crash Watchdog","watchdog","recovery restart"),
    row(Page::General,"Claim Bare Windows Key","claim_win_key","win keyboard start"),
    row(Page::General,"Windows shell components","neuter_shell_hosts","disable experience hosts"),
    row(Page::General,"Close idle Explorer","auto_reap_explorer","folders reap"),
    row(Page::General,"Native shortcuts and volume","claim_shell_chords","win shell chords osd audio"),
    row(Page::General,"Launcher Shortcut","hotkey","keys alt space keyboard"),
    row(Page::General,"Launcher Position","position","top bottom center"),
    row(Page::General,"Maximum Results","max_results","search rows limit count"),
    row(Page::General,"Show Recent Apps","show_recent","launcher history"),
    row(Page::DockPanel,"Display Mode","display_mode","floating taskbar appbar"),
    row(Page::DockPanel,"Panel Edge","panel_edge","left right top bottom side vertical taskbar"),
    row(Page::DockPanel,"Panel Alignment","panel_align","center centre taskbar"),
    row(Page::DockPanel,"Show Dock","dock","taskbar tray clock"),
    row(Page::DockPanel,"Auto-Hide Dock","dock_autohide","hide taskbar pointer reveal"),
    row(Page::DockPanel,"Show Search Button","dock_search_button","launcher"),
    row(Page::DockPanel,"Dock Monitor","dock_screen","display screen primary"),
    row(Page::DockPanel,"Window Hover List","window_list","titles windows mouse popup"),
    row(Page::DockPanel,"Dock Icon Size","dock_icon_size","large small scale taskbar"),
    row(Page::DockPanel,"Pinned Dock Apps","pins","unpin clear shortcuts"),
    row(Page::WindowManager,"Hybrid Window Manager","wm_enabled","enable alt tab task view snap"),
    row(Page::WindowManager,"Master-Stack Tiling","wm_tiling","dynamic tile layout"),
    row(Page::WindowManager,"Tile & Snap Gap","wm_gap","tiling space padding"),
    row(Page::WindowManager,"Focused Window Border","wm_borders","dwm outline"),
    row(Page::WindowManager,"Focused Border Color","wm_border_color","accent hex colour"),
    row(Page::Appearance,"Theme","theme","system light dark"),
    row(Page::Appearance,"Surface Backdrop","backdrop","blur acrylic mica transparency"),
    row(Page::Appearance,"Custom Surface Tint","dock_color","taskbar hex colour color alpha"),
    row(Page::Search,"Web Search URL","search_url","browser engine query"),
    row(Page::Search,"File Search","file_search","indexing local ?"),
    row(Page::Search,"Prefer Everything Index","file_search_everything","provider voidtools"),
    row(Page::Search,"Excluded Folders","file_search_exclude","ignore skip directory filter"),
    row(Page::About,"Automatic Updates","auto_update","download notify"),
    row(Page::About,"Update Check Interval","update_check_hours","frequency hours"),
    row(Page::About,"Check for Updates","updates","install restart release version"),
    row(Page::About,"Configuration File","config","open config.toml"),
    row(Page::About,"Source Repository","repository","github source code"),
    row(Page::About,"Issue Tracker","issues","report bug"),
];

fn contains(haystack: &str, word: &str) -> bool {
    haystack
        .as_bytes()
        .windows(word.len())
        .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
}

impl Entry {
    fn rank(self, query: &str) -> Option<u16> {
        if query.is_empty() || self.key.eq_ignore_ascii_case(query) || self.label.eq_ignore_ascii_case(query) {
            return Some(0);
        }
        let mut score = 0;
        for word in query.split_whitespace() {
            score += if self
                .label
                .as_bytes()
                .get(..word.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(word.as_bytes()))
            {
                1
            } else if contains(self.label, word) {
                2
            } else if contains(self.key, word) {
                3
            } else if contains(self.words, word) {
                4
            } else if contains(self.page.label(), word) {
                5
            } else {
                return None;
            };
        }
        Some(score)
    }
}

pub(super) struct Finder {
    pub editor: Editor,
    pub previous: Viewport,
    pub cursor: usize,
    travel: i32,
    matches: [usize; ENTRIES.len()],
    len: usize,
}

impl Finder {
    pub fn new(previous: Viewport) -> Self {
        let mut this = Self {
            editor: Editor::default(),
            previous,
            cursor: 0,
            travel: 0,
            matches: [0; ENTRIES.len()],
            len: 0,
        };
        this.refresh();
        this
    }
    pub fn refresh(&mut self) {
        self.cursor = 0;
        self.travel = 0;
        self.len = 0;
        let mut scores = [0; ENTRIES.len()];
        let query = self.editor.text().trim();
        for (i, entry) in ENTRIES.iter().enumerate() {
            if let Some(rank) = entry.rank(query) {
                scores[i] = rank;
                self.matches[self.len] = i;
                self.len += 1;
            }
        }
        self.matches[..self.len].sort_unstable_by_key(|&i| (scores[i], i));
    }
    pub fn results(&self) -> &[usize] {
        &self.matches[..self.len]
    }
    pub fn selected(&self) -> Option<usize> {
        self.results().get(self.cursor).copied()
    }
    pub fn step(&mut self, amount: isize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(amount)
            .min(self.len.saturating_sub(1));
    }
    pub fn wheel(&mut self, delta: i16) -> bool {
        self.travel += i32::from(delta);
        let before = self.cursor;
        self.step(-(self.travel / 120) as isize);
        self.travel %= 120;
        self.cursor != before
    }

    pub fn type_unit(&mut self, unit: u16) -> bool {
        let changed = if matches!(unit, 8 | 127) {
            self.editor.backspace(unit == 127)
        } else {
            self.editor.push_utf16_bounded(unit, 128)
        };
        if changed {
            self.refresh();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_keys_aliases_and_sections_resolve_without_live_values() {
        let mut find = Finder::new(Viewport::default());
        for (query, key) in [
            ("   DARK ", "theme"),
            ("WM_gap", "wm_gap"),
            ("panel   vertical", "panel_edge"),
            ("voidtools", "file_search_everything"),
            ("dock hover", "window_list"),
            ("Launcher shortcut", "hotkey"),
            ("file ignore", "file_search_exclude"),
            ("update hours", "update_check_hours"),
            ("config.toml", "config"),
        ] {
            find.editor.set_text(query);
            find.refresh();
            assert_eq!(ENTRIES[find.selected().unwrap()].key, key, "{query}");
        }
        for (i, entry) in ENTRIES.iter().enumerate() {
            find.editor.set_text(entry.key);
            find.refresh();
            assert_eq!(find.selected(), Some(i));
        }
    }
    #[test]
    fn precision_scrolling_preserves_fractional_input_until_the_query_changes() {
        let mut finder = Finder::new(Viewport::default());
        assert!(!finder.wheel(-40));
        assert!(finder.wheel(-80));
        assert_eq!(finder.cursor, 1);
        assert!(!finder.wheel(-60));
        finder.type_unit(u16::from(b'd'));
        assert!(!finder.wheel(-60));
        assert_eq!(finder.cursor, 0);
        assert!(finder.wheel(-60));
        assert!(finder.wheel(i16::MAX));
        assert_eq!(finder.cursor, 0);
    }

    #[test]
    fn no_results_and_utf16_edits_leave_no_stale_destination() {
        let mut find = Finder::new(Viewport::default());
        find.step(999);
        assert_eq!(find.cursor, ENTRIES.len() - 1);
        for unit in "🛰".encode_utf16() {
            find.type_unit(unit);
        }
        assert_eq!(find.selected(), None);
        find.step(-1);
        assert!(find.type_unit(8));
        assert_eq!(find.selected(), Some(0));
        for _ in 0..256 {
            find.type_unit(65);
        }
        assert_eq!(find.editor.text().len(), 128);
    }
}
