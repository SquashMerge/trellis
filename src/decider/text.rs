//! The Python `str` semantics the reference packet builder relies on.
//!
//! The reference is Python, so whitespace, line breaks, word characters and printability
//! follow `str.isspace`, `str.splitlines`, the `re` module's `\w` and `str.isprintable`,
//! not Rust's own definitions. Lengths and slices count code points, as Python's do.

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};

/// `str.isspace()`: Unicode `White_Space` plus the four ASCII separators U+001C–U+001F,
/// which Python counts as whitespace and Rust does not.
pub(super) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.isalnum()`: a letter or a number.
pub(super) fn is_alnum(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    let category = CodePointMapData::<GeneralCategory>::new().get(c);
    GeneralCategoryGroup::Letter.contains(category)
        || GeneralCategoryGroup::Number.contains(category)
}

/// The `re` module's `\w` on a `str` pattern.
pub(super) fn is_word(c: char) -> bool {
    c == '_' || is_alnum(c)
}

/// `str.isprintable()` for one character: not a control, format, surrogate, private-use,
/// unassigned or separator character, except the ASCII space.
pub(super) fn is_printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_ascii() {
        return c.is_ascii_graphic();
    }
    let category = CodePointMapData::<GeneralCategory>::new().get(c);
    !GeneralCategoryGroup::Other.contains(category)
        && !GeneralCategoryGroup::Separator.contains(category)
}

/// `str.strip()`.
pub(super) fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `' '.join(s.split())`.
pub(super) fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split(is_space).filter(|word| !word.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// `s[:n]`, counting code points.
pub(super) fn head(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((at, _)) => &s[..at],
        None => s,
    }
}

/// `str.splitlines()`: lines split at every Python line boundary, `\r\n` counting as one,
/// with no trailing empty line.
pub(super) fn splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !boundary {
            continue;
        }
        lines.push(&s[start..at]);
        start = at + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
            chars.next();
            start += 1;
        }
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// `bytes.rstrip()`: trailing ASCII whitespace removed.
pub(super) fn rstrip_bytes(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
        .map_or(0, |at| at + 1);
    &bytes[..end]
}

/// The text with every character mapped to an ASCII stand-in of the same class for the
/// reference's regular expressions, whose literals are all ASCII: a Python word character
/// to `0` (word, but in no literal and outside `[a-zA-Z_]`), Python whitespace to a space,
/// and anything else non-ASCII to U+0001. A match on the result is a match on the text
/// under Python's `\w`, `\b` and `\s`.
pub(super) fn regex_view(s: &str) -> String {
    s.chars()
        .map(|c| {
            if ('\u{1c}'..='\u{1f}').contains(&c) {
                ' '
            } else if c.is_ascii() {
                c
            } else if is_word(c) {
                '0'
            } else if is_space(c) {
                ' '
            } else {
                '\u{1}'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_follows_python() {
        assert!(is_space('\u{1c}') && is_space('\u{a0}') && is_space('\u{2028}'));
        assert!(!is_space('\u{200b}') && !is_space('x'));
        assert_eq!(collapse("  a\t\u{a0}b \u{1f} c  "), "a b c");
        assert_eq!(strip("\u{3000} x \n"), "x");
    }

    #[test]
    fn splitlines_follows_python() {
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(splitlines("\n"), vec![""]);
        assert_eq!(splitlines("a\r\nb\rc\u{2028}d\n"), vec!["a", "b", "c", "d"]);
        assert_eq!(splitlines("a\n\nb"), vec!["a", "", "b"]);
        assert_eq!(splitlines("a\x0cb\x1dc"), vec!["a", "b", "c"]);
    }

    #[test]
    fn word_and_printable_classes_follow_python() {
        assert!(is_word('é') && is_word('²') && is_word('_') && is_word('٣'));
        assert!(!is_word('\u{301}') && !is_word('$'));
        assert!(is_printable('é') && is_printable(' ') && is_printable('…'));
        assert!(!is_printable('\u{a0}') && !is_printable('\u{200b}') && !is_printable('\n'));
        assert!(!is_printable('\u{e000}'));
    }

    #[test]
    fn head_counts_code_points() {
        assert_eq!(head("héllo", 2), "hé");
        assert_eq!(head("hi", 5), "hi");
    }

    #[test]
    fn regex_view_keeps_ascii_and_maps_classes() {
        assert_eq!(regex_view("Err(é\u{a0}\u{301})"), "Err(0 \u{1})");
    }
}
