//! Allocation-reusing label helpers for native renderers. Buffers belong to
//! one render target; no global scratch space or platform state is required.

/// Replace the previous contents with DirectWrite code units, without a terminator.
pub fn encode_label(buffer: &mut Vec<u16>, text: &str) {
    buffer.clear();
    buffer.extend(text.encode_utf16());
}

/// A window caption can contain explicit line breaks even with word wrap
/// off. Keep one UTF-16 unit per separator so character ranges stay valid.
pub fn encode_row(buffer: &mut Vec<u16>, text: &str) {
    buffer.clear();
    buffer.extend(text.encode_utf16().map(|unit| match unit {
        0x09..=0x0d | 0x85 | 0x2028 | 0x2029 => u16::from(b' '),
        _ => unit,
    }));
}

/// Render a dynamic label without a temporary formatted String.
pub fn compose<'a>(buffer: &'a mut String, text: std::fmt::Arguments<'_>) -> &'a str {
    buffer.clear();
    if std::fmt::write(buffer, text).is_err() {
        buffer.clear();
    }
    buffer
}

/// Uppercase the leading scalar, including multi-scalar expansions such as ß → SS.
pub fn initial<'a>(buffer: &'a mut String, title: &str) -> &'a str {
    buffer.clear();
    if let Some(first) = title.chars().next() {
        buffer.extend(first.to_uppercase());
    }
    buffer
}

/// Only an entire, unambiguous short extension may replace the page glyph.
/// The caller supplies a path, not a potentially simplified display name.
pub fn file_tag<'a>(buffer: &'a mut String, path: &str) -> Option<&'a str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || !(1..=4).contains(&ext.len()) || !ext.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    buffer.clear();
    buffer.push_str(ext);
    buffer.make_ascii_uppercase();
    Some(buffer)
}

/// Prefer a uniform 12 DIP label. If it cannot fit at 9 DIPs, show the
/// ordinary file glyph instead of tiny type or a misleading abbreviation.
pub fn file_tag_size(font: f32, width: f32, available: f32) -> Option<f32> {
    if ![font, width, available].iter().all(|n| n.is_finite() && *n > 0.0) {
        return None;
    }
    let size = (font * available / width).min(12.0);
    (size >= 9.0).then_some(size)
}

/// Write only the shortcuts that apply to this row in the current view.
pub fn write_hint(buffer: &mut Vec<u16>, verb: &str, more: bool) {
    buffer.clear();
    if !verb.is_empty() {
        buffer.extend(verb.encode_utf16());
        buffer.extend(" ↵".encode_utf16());
    }
    if more {
        if !verb.is_empty() {
            buffer.extend("   ".encode_utf16());
        }
        buffer.extend("Tab ⇥".encode_utf16());
    }
}

/// One layout per visible row, query or scope chip. The owning render
/// target supplies one stable text format and releases the slot with it.
pub struct LayoutSlot<T> {
    text: String,
    size: (f32, f32),
    highlights: Vec<(u32, u32)>,
    layout: Option<T>,
}

impl<T> Default for LayoutSlot<T> {
    fn default() -> Self {
        Self {
            text: String::new(),
            size: (0.0, 0.0),
            highlights: Vec::new(),
            layout: None,
        }
    }
}

impl<T> LayoutSlot<T> {
    /// Publish the new key only after shaping and applying every effect.
    /// A hit borrows the existing layout and never touches the UTF-16 scratch.
    pub fn shape<E>(
        &mut self,
        text: &str,
        size: (f32, f32),
        highlights: &[(u32, u32)],
        scratch: &mut Vec<u16>,
        build: impl FnOnce(&[u16]) -> Result<T, E>,
    ) -> Result<&T, E> {
        if self.layout.is_none() || self.size != size || self.text != text || self.highlights != highlights {
            // Launcher titles, query and chip all use a single-line format.
            encode_row(scratch, text);
            let layout = build(scratch)?;
            text.clone_into(&mut self.text);
            highlights.clone_into(&mut self.highlights);
            self.size = size;
            self.layout = Some(layout);
        }
        Ok(self
            .layout
            .as_ref()
            .expect("a cache miss installs a layout or returns an error"))
    }
}

/// Follow the *item index* as visible rows scroll, rather than re-shaping
/// every title at its new screen position. Cache hits still require equal
/// text, dimensions and highlights. No offscreen list entries are retained.
pub fn align_rows<T: Default>(rows: &mut Vec<T>, previous: usize, first: usize, count: usize) {
    let old = rows.len();
    if old < count {
        rows.resize_with(count, T::default);
    }
    if first > previous && first - previous < old {
        rows.rotate_left(first - previous);
    } else if previous > first && previous - first < count {
        rows.rotate_right(previous - first);
    }
    rows.truncate(count);
}

#[cfg(test)]
mod tests {
    use super::{LayoutSlot, align_rows, compose, encode_label, initial, write_hint};
    #[test]
    fn file_tags_use_only_the_last_whole_extension_and_reuse_storage() {
        let mut label = String::with_capacity(8);
        let ptr = label.as_ptr();
        for (name, tag) in [
            (r"C:\notes.md\June β.pDf", "PDF"),
            ("folder/file.txt.exe", "EXE"),
            ("archive.tar.gz", "GZ"),
            ("video.mp4", "MP4"),
            ("設計.DOCX", "DOCX"),
        ] {
            assert_eq!(super::file_tag(&mut label, name), Some(tag));
            assert_eq!(label.as_ptr(), ptr);
        }
        for name in [
            ".txt",
            "name",
            "archive.",
            "log.jsonl",
            "pkg.7-z",
            "data.файл",
            "x.p\ndf",
            "a.b/none",
            r"foo.tmp\bar",
            "name.txt:other",
        ] {
            assert_eq!(super::file_tag(&mut label, name), None);
        }
    }

    #[test]
    fn wide_file_labels_fit_or_revert_to_a_glyph() {
        assert_eq!(super::file_tag_size(15.0, 18.0, 28.0), Some(12.0));
        assert_eq!(super::file_tag_size(15.0, 42.0, 28.0), Some(10.0));
        assert_eq!(super::file_tag_size(15.0, 48.0, 28.0), None);
        for width in [0.0, -1.0, f32::INFINITY, f32::NAN] {
            assert_eq!(super::file_tag_size(15.0, width, 28.0), None);
        }
        for w in 1..=1200 {
            let width = w as f32 / 10.0;
            if let Some(size) = super::file_tag_size(15.0, width, 28.0) {
                assert!((9.0..=12.0).contains(&size));
                assert!(width * size / 15.0 <= 28.001);
            }
        }
    }

    #[test]
    fn hard_breaks_stay_on_one_row_without_shifting_unicode_ranges() {
        let title = "🍉\r\nデータ\tA\u{b}B\u{c}C\u{85}D\u{2028}E\u{2029}א";
        let mut units = Vec::with_capacity(48);
        let start = units.as_ptr();
        super::encode_row(&mut units, title);
        assert_eq!(String::from_utf16(&units).unwrap(), "🍉  データ A B C D E א");
        assert_eq!(units.len(), title.encode_utf16().count());
        let mut slot = LayoutSlot::default();
        let visible = slot
            .shape(title, (80.0, 18.0), &[(4, 3)], &mut units, |row| {
                String::from_utf16(row)
            })
            .expect("well-formed caption");
        assert_eq!(visible, "🍉  データ A B C D E א");
        super::encode_row(&mut units, "a");
        assert_eq!(units, [u16::from(b'a')]);
        assert_eq!(start, units.as_ptr());
    }

    #[test]
    fn layout_keys_track_unicode_highlights_size_and_failed_builds() {
        let mut slot = LayoutSlot::default();
        let mut scratch = Vec::new();
        let mut builds = 0;
        let mut get = |text: &str, width, height, ranges: &[(u32, u32)], fail| {
            slot.shape(text, (width, height), ranges, &mut scratch, |wide| {
                assert_eq!(String::from_utf16(wide).unwrap(), text);
                builds += 1;
                if fail { Err("failed layout") } else { Ok(builds) }
            })
            .copied()
        };
        let text = "💡 café";
        assert_eq!(get(text, 96., 20., &[], false), Ok(1));
        assert_eq!(get(text, 96., 20., &[], true), Ok(1));
        assert_eq!(get(text, 96., 20., &[(0, 2)], false), Ok(2));
        assert_eq!(get(text, 96., 20., &[(3, 4)], false), Ok(3));
        assert_eq!(get(text, 100., 20., &[(3, 4)], false), Ok(4));
        assert_eq!(get(text, 100., 22., &[(3, 4)], false), Ok(5));
        assert_eq!(get("other", 100., 22., &[], true), Err("failed layout"));
        assert_eq!(get(text, 100., 22., &[(3, 4)], true), Ok(5));
        assert_eq!(get("other", 100., 22., &[], false), Ok(7));
        assert_eq!(get("", 100., 22., &[], false), Ok(8));
    }

    #[test]
    fn scrolling_and_resizing_keep_every_overlapping_index() {
        for old in 0..=20 {
            for len in 0..=20 {
                for first in 0..=48 {
                    let previous = 24;
                    let mut rows: Vec<_> = (previous..previous + old).map(Some).collect();
                    align_rows(&mut rows, previous, first, len);
                    assert_eq!(rows.len(), len);
                    for (i, row) in rows.into_iter().enumerate() {
                        if (previous..previous + old).contains(&(i + first)) {
                            assert_eq!(row, Some(i + first));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn one_step_scroll_shapes_only_the_new_title() {
        let mut slots: Vec<LayoutSlot<usize>> = Vec::new();
        let mut scratch = Vec::with_capacity(96);
        let mut start = 0;
        let mut builds = 0;
        for first in (0..=20).chain((0..20).rev()) {
            align_rows(&mut slots, start, first, 8);
            for (row, slot) in slots.iter_mut().enumerate() {
                let index = first + row;
                let text = format!("App {index:02}");
                let layout = slot
                    .shape(&text, (100., 20.), &[(0, 3)], &mut scratch, |_| {
                        builds += 1;
                        Ok::<_, ()>(index)
                    })
                    .unwrap();
                assert_eq!(*layout, index);
            }
            start = first;
        }
        assert_eq!(builds, 8 + 40);
    }

    #[test]
    fn label_scratch_preserves_unicode_and_never_reuses_stale_text() {
        let mut label = String::with_capacity(128);
        let mut wide = Vec::with_capacity(512);
        for title in ["ßeta", "Éditeur", "🗀 Files", "", "Καλημέρα"] {
            let letter = initial(&mut label, title);
            assert_eq!(
                letter,
                title.chars().take(1).flat_map(char::to_uppercase).collect::<String>()
            );
            encode_label(&mut wide, letter);
            assert!(wide.iter().copied().eq(letter.encode_utf16()));
            let value = compose(&mut label, format_args!("{title} · Muted"));
            assert_eq!(value, format!("{title} · Muted"));
            encode_label(&mut wide, value);
            assert!(wide.iter().copied().eq(value.encode_utf16()));
        }
        assert_eq!(compose(&mut label, format_args!("{}%", 78)), "78%");
        assert_eq!(initial(&mut label, ""), "");
        encode_label(&mut wide, "");
        assert!(wide.is_empty());
        assert_eq!(label.capacity(), 128);
        assert_eq!(wide.capacity(), 512);
    }

    #[test]
    fn action_hint_reuses_storage_without_stale_or_unavailable_keys() {
        let mut hint = Vec::with_capacity(48);
        for (verb, more, expected) in [
            ("Switch", true, "Switch ↵   Tab ⇥"),
            ("Open", false, "Open ↵"),
            ("", true, "Tab ⇥"),
            ("", false, ""),
            ("Theme", false, "Theme ↵"),
        ] {
            write_hint(&mut hint, verb, more);
            assert_eq!(String::from_utf16(&hint).unwrap(), expected);
            assert_eq!(hint.capacity(), 48);
        }
    }
}
