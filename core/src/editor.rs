//! Single-line text editing: caret, selection and movement by word.
//! Positions use byte offsets at character boundaries.

use std::ops::Range;

#[derive(Default)]
pub struct Editor {
    text: String,
    caret: usize,
    anchor: usize,
    high_surrogate: Option<u16>,
}

impl Editor {
    /// A completed search must not restore a pending UTF-16 unit or selection.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Replace a whole query, e.g. when returning from a scoped list. Reuse the
    /// input allocation and put both ends of the selection at a byte boundary.
    pub fn set_text(&mut self, text: &str) {
        self.text.clear();
        self.text.push_str(text);
        self.caret = self.text.len();
        self.anchor = self.caret;
        self.high_surrogate = None;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn anchor(&self) -> usize {
        self.anchor
    }

    pub fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn select_all(&mut self) {
        self.high_surrogate = None;
        self.anchor = 0;
        self.caret = self.text.len();
    }

    pub fn insert(&mut self, s: &str) {
        self.high_surrogate = None;
        let range = self.selection();
        self.text.replace_range(range.clone(), s);
        self.caret = range.start + s.len();
        self.anchor = self.caret;
    }

    /// A focus change can interrupt a multi-message character. Retain the
    /// draft, selection and caret but never pair units across focus changes.
    pub fn cancel_pending_utf16(&mut self) {
        self.high_surrogate = None;
    }

    /// Buffers UTF-16 surrogate pairs from separate `WM_CHAR` messages.
    /// Returns true when a complete character changes the text.
    pub fn push_utf16(&mut self, unit: u16) -> bool {
        self.push_utf16_bounded(unit, usize::MAX)
    }

    /// Limit the resulting UTF-8 text, not incoming UTF-16 units. A full
    /// draft can still replace selected text. Reject a complete scalar as a
    /// unit when it would overflow, preserving the selection and caret.
    pub fn push_utf16_bounded(&mut self, unit: u16, max_bytes: usize) -> bool {
        let ch = match unit {
            0xD800..=0xDBFF => {
                self.high_surrogate = Some(unit);
                return false;
            }
            0xDC00..=0xDFFF => {
                let Some(high) = self.high_surrogate.take() else {
                    return false;
                };
                let Some(Ok(ch)) = char::decode_utf16([high, unit]).next() else {
                    return false;
                };
                ch
            }
            _ => {
                self.high_surrogate = None;
                let Some(ch) = char::from_u32(u32::from(unit)).filter(|ch| !ch.is_control()) else {
                    return false;
                };
                ch
            }
        };
        let retained = self.text.len() - self.selection().len();
        if ch.len_utf8() > max_bytes.saturating_sub(retained) {
            return false;
        }
        self.insert(ch.encode_utf8(&mut [0; 4]));
        true
    }

    pub fn backspace(&mut self, word: bool) -> bool {
        self.high_surrogate = None;
        if self.has_selection() {
            self.insert("");
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        let start = if word {
            self.prev_word(self.caret)
        } else {
            self.prev_char(self.caret)
        };
        self.text.replace_range(start..self.caret, "");
        self.caret = start;
        self.anchor = start;
        true
    }

    pub fn delete(&mut self, word: bool) -> bool {
        self.high_surrogate = None;
        if self.has_selection() {
            self.insert("");
            return true;
        }
        if self.caret == self.text.len() {
            return false;
        }
        let end = if word {
            self.next_word(self.caret)
        } else {
            self.next_char(self.caret)
        };
        self.text.replace_range(self.caret..end, "");
        true
    }

    pub fn left(&mut self, word: bool, extend: bool) {
        if !extend && self.has_selection() {
            let start = self.selection().start;
            self.move_to(start, false);
        } else {
            let pos = if word {
                self.prev_word(self.caret)
            } else {
                self.prev_char(self.caret)
            };
            self.move_to(pos, extend);
        }
    }

    pub fn right(&mut self, word: bool, extend: bool) {
        if !extend && self.has_selection() {
            let end = self.selection().end;
            self.move_to(end, false);
        } else {
            let pos = if word {
                self.next_word(self.caret)
            } else {
                self.next_char(self.caret)
            };
            self.move_to(pos, extend);
        }
    }

    pub fn home(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn end(&mut self, extend: bool) {
        self.move_to(self.text.len(), extend);
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        self.high_surrogate = None;
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
    }

    fn prev_char(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(j, _)| j)
    }

    fn next_char(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    fn char_before(&self, i: usize) -> Option<char> {
        self.text[..i].chars().next_back()
    }

    fn char_at(&self, i: usize) -> Option<char> {
        self.text[i..].chars().next()
    }

    fn prev_word(&self, mut i: usize) -> usize {
        while self.char_before(i).is_some_and(char::is_whitespace) {
            i = self.prev_char(i);
        }
        while self.char_before(i).is_some_and(|c| !c.is_whitespace()) {
            i = self.prev_char(i);
        }
        i
    }

    fn next_word(&self, mut i: usize) -> usize {
        while self.char_at(i).is_some_and(|c| !c.is_whitespace()) {
            i = self.next_char(i);
        }
        while self.char_at(i).is_some_and(char::is_whitespace) {
            i = self.next_char(i);
        }
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Editor {
        let mut e = Editor::default();
        for unit in s.encode_utf16() {
            e.push_utf16(unit);
        }
        e
    }

    #[test]
    fn replacing_a_query_discards_selection_and_partial_input() {
        let mut e = typed("resume");
        e.select_all();
        assert!(!e.push_utf16(0xD83D));
        e.set_text("résumé 💡");
        assert!(!e.push_utf16(0xDE00));
        assert_eq!(e.text(), "résumé 💡");
        assert_eq!((e.anchor(), e.caret()), (e.text().len(), e.text().len()));
        e.home(true);
        assert!(!e.push_utf16(0xD83D));
        e.clear();
        assert!(!e.push_utf16(0xDE00));
        assert_eq!((e.text(), e.selection()), ("", 0..0));
    }

    #[test]
    fn bounded_input_replaces_selections_atomically_by_completed_character() {
        let mut e = typed("abc");
        e.left(false, true);
        for unit in "💡".encode_utf16() {
            assert!(!e.push_utf16_bounded(unit, 5));
        }
        assert_eq!((e.text(), e.selected_text()), ("abc", "c"));
        assert!(!e.push_utf16_bounded(0xDCA1, 6));
        assert!(!e.push_utf16_bounded(0xD83D, 6));
        assert!(e.push_utf16_bounded(0xDCA1, 6));
        assert_eq!(e.text(), "ab💡");
        assert!(!e.push_utf16_bounded(65, 6));
        e.select_all();
        assert!(!e.push_utf16_bounded(65, 0));
        assert!(e.push_utf16_bounded(65, 1));
        assert_eq!(e.text(), "A");
    }

    #[test]
    fn bounded_input_never_splits_or_drops_a_selection_at_the_limit() {
        let mut editor = Editor::default();
        for ch in ['a', 'é', '中', '💡'] {
            for len in 250..=256 {
                let start = "x".repeat(len);
                for selected in 0..=4 {
                    editor.set_text(&start);
                    for _ in 0..selected {
                        editor.left(false, true);
                    }
                    let mut accepted = false;
                    for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
                        accepted |= editor.push_utf16_bounded(unit, 256);
                    }
                    assert_eq!(accepted, len - selected + ch.len_utf8() <= 256);
                    if accepted {
                        assert_eq!(editor.text(), format!("{}{ch}", &start[..len - selected]));
                        assert!(!editor.has_selection());
                    } else {
                        assert_eq!(editor.text(), start);
                        assert_eq!(editor.selection(), len - selected..len);
                    }
                }
            }
        }
    }

    #[test]
    fn interrupted_input_preserves_draft_and_selection() {
        let mut editor = typed("draft 💡");
        editor.left(false, true);
        assert!(!editor.push_utf16(0xD83D));
        editor.cancel_pending_utf16();
        assert!(!editor.push_utf16(0xDE00));
        assert_eq!(editor.text(), "draft 💡");
        assert_eq!(editor.selected_text(), "💡");
        assert_eq!(editor.caret(), 6);
    }

    #[test]
    fn a_complete_pair_replaces_selection_once_and_can_be_deleted_once() {
        let mut e = typed("old");
        e.select_all();
        assert!(!e.push_utf16(0xD83D));
        assert_eq!(e.selected_text(), "old");
        assert!(e.push_utf16(0xDE00));
        assert_eq!(e.text(), "😀");
        assert_eq!(e.selection(), 4..4);
        assert!(e.backspace(false));
        assert_eq!(e.text(), "");
        assert!(!e.push_utf16(0xDE00));
    }

    #[test]
    fn interrupted_utf16_input_does_not_cross_a_paste_or_caret_move() {
        let mut e = typed("a");
        assert!(!e.push_utf16(0xD83D));
        e.insert("b");
        assert!(!e.push_utf16(0xDE00));
        assert!(!e.push_utf16(0xD83D));
        e.left(false, false);
        assert!(!e.push_utf16(0xDE00));
        assert_eq!(e.text(), "ab");
        assert_eq!(e.selection(), 1..1);
    }

    #[test]
    fn types_and_deletes_characters_and_words() {
        let mut e = typed("hello wörld 🎉");
        assert_eq!(e.text(), "hello wörld 🎉");
        e.backspace(false);
        assert_eq!(e.text(), "hello wörld ");
        e.backspace(true);
        assert_eq!(e.text(), "hello ");
        e.left(true, false);
        e.delete(true);
        assert_eq!(e.text(), "");
    }

    #[test]
    fn typing_replaces_selected_text() {
        let mut e = typed("notepad");
        e.select_all();
        assert_eq!(e.selected_text(), "notepad");
        e.push_utf16('c' as u16);
        assert_eq!(e.text(), "c");
        e.home(false);
        e.end(true);
        assert_eq!(e.selection(), 0..1);
    }
}
