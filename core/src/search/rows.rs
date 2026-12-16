//! Synchronous launcher rows with a replaceable, asynchronous file segment.

use std::ops::{Deref, Range};

/// Own each action and its strings just once. Expose only a read-only slice:
/// arbitrary edits could invalidate the file range. A display cap hides rows
/// without losing the web action when a later pass returns fewer files.
pub struct SearchRows<T> {
    rows: Vec<T>,
    files: Range<usize>,
    limit: usize,
}

impl<T> Default for SearchRows<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            files: 0..0,
            limit: usize::MAX,
        }
    }
}

impl<T> Deref for SearchRows<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.rows[..self.limit.min(self.rows.len())]
    }
}

impl<T> SearchRows<T> {
    /// A refresh of apps or commands can change the insertion point without
    /// changing the active file query. Move its existing rows to that point.
    pub fn set_base(&mut self, mut base: Vec<T>, before: usize, limit: Option<usize>) {
        let start = before.min(base.len());
        let count = self.files.len();
        if count != 0 {
            base.splice(start..start, self.rows.drain(self.files.clone()));
        }
        self.rows = base;
        self.files = start..start + count;
        self.limit = limit.unwrap_or(usize::MAX);
    }

    /// Keep the selection on screen without scrolling past the last full
    /// page. A later file pass can remove most of the rows at once.
    pub fn scroll_for(&self, selected: usize, first: usize, visible: usize) -> usize {
        let len = self.len();
        if len == 0 {
            return 0;
        }
        let selected = selected.min(len - 1);
        let rows = visible.clamp(1, len);
        let earliest = (selected + 1).saturating_sub(rows);
        let latest = selected.min(len - rows);
        first.clamp(earliest, latest)
    }

    pub fn has_files(&self) -> bool {
        !self.files.is_empty()
    }

    pub fn replace_files(&mut self, files: impl IntoIterator<Item = T>) {
        let base_len = self.rows.len() - self.files.len();
        self.rows.splice(self.files.clone(), files);
        self.files.end = self.files.start + (self.rows.len() - base_len);
    }

    pub fn clear_files(&mut self) {
        self.rows.drain(self.files.clone());
        self.files.end = self.files.start;
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.files = 0..0;
        self.limit = usize::MAX;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_move_non_clone_rows_without_losing_the_web_action() {
        #[derive(Debug, PartialEq)]
        struct Item(&'static str);
        let mut rows = SearchRows::default();
        rows.set_base(vec![Item("app"), Item("web")], 1, None);
        rows.replace_files([Item("pending")]);
        assert_eq!(&*rows, [Item("app"), Item("pending"), Item("web")]);
        rows.replace_files([Item("file"), Item("folder")]);
        rows.set_base(vec![Item("web")], 0, None);
        assert_eq!(&*rows, [Item("file"), Item("folder"), Item("web")]);
        rows.clear_files();
        assert_eq!(&*rows, [Item("web")]);
    }

    #[test]
    fn truncation_does_not_discard_hidden_files_or_the_web_row() {
        let mut rows = SearchRows::default();
        rows.set_base(vec![1, 9], 1, Some(2));
        rows.replace_files(2..7);
        assert_eq!(&*rows, [1, 2]);
        rows.set_base(vec![1, 8, 9], 2, Some(0));
        assert!(rows.is_empty() && rows.has_files());
        rows.set_base(vec![1, 9], 1, None);
        assert_eq!(&*rows, [1, 2, 3, 4, 5, 6, 9]);
        rows.replace_files([]);
        assert_eq!(&*rows, [1, 9]);
        assert!(!rows.has_files());
    }

    #[test]
    fn shrinking_a_scrolled_file_pass_keeps_all_remaining_rows_visible() {
        let mut rows = SearchRows::default();
        rows.set_base(vec!["app", "web"], 1, None);
        rows.replace_files(["a", "b", "c", "d", "e"]);
        let first = rows.scroll_for(6, 0, 4);
        assert_eq!(first, 3);
        rows.replace_files([]);
        assert_eq!(rows.scroll_for(1, first, 4), 0);
        rows.clear();
        assert_eq!(rows.scroll_for(usize::MAX, first, 0), 0);
    }

    #[test]
    fn scrolling_obeys_both_display_caps_and_the_current_selection() {
        let mut rows = SearchRows::default();
        rows.set_base((0..100).collect(), 0, Some(30));
        for height in 0..=35 {
            for item in 0..=40 {
                for first in [0, 1, 12, 29, 48, usize::MAX] {
                    let at = rows.scroll_for(item, first, height);
                    let selected = item.min(rows.len() - 1);
                    let shown = height.clamp(1, rows.len());
                    assert!(at <= selected && selected < at + shown);
                    assert!(at + shown <= rows.len());
                }
            }
        }
    }

    #[test]
    fn mixed_edits_match_a_fresh_merge() {
        let mut rows = SearchRows::default();
        let mut base = Vec::new();
        let mut files = Vec::new();
        let mut index = 0;
        let mut limit = None;
        let mut seed = 13_u32;
        let mut next = |n| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as usize >> 8) % n
        };
        for _ in 0..4096 {
            match next(11) {
                0 => {
                    base.clear();
                    files.clear();
                    index = 0;
                    limit = None;
                    rows.clear();
                }
                1 | 2 => {
                    files.clear();
                    rows.clear_files();
                }
                3..=6 => {
                    files = (100..100 + next(30)).collect();
                    rows.replace_files(files.iter().copied());
                }
                _ => {
                    base = (0..next(48)).collect();
                    index = next(base.len() + 4);
                    limit = (next(2) == 0).then(|| next(48));
                    rows.set_base(base.clone(), index, limit);
                }
            }
            let split = index.min(base.len());
            let expected: Vec<_> = base[..split]
                .iter()
                .chain(&files)
                .chain(&base[split..])
                .take(limit.unwrap_or(usize::MAX))
                .copied()
                .collect();
            assert_eq!(&*rows, expected);
            assert_eq!(rows.has_files(), !files.is_empty());
        }
    }
}
