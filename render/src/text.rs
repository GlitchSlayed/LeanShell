//! Allocation-reusing label helpers for native renderers. Buffers belong to
//! one render target; no global scratch space or platform state is required.

/// Replace the previous contents with DirectWrite code units, without a terminator.
pub fn encode_label(buffer: &mut Vec<u16>, text: &str) {
    buffer.clear();
    buffer.extend(text.encode_utf16());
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

#[cfg(test)]
mod tests {
    use super::{compose, encode_label, initial, write_hint};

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
