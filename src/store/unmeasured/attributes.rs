//! #1813: the names a Rust text's helper-attribute strings spell. A derive or an attribute
//! macro may read such a string as code (`#[serde(deserialize_with = "module::function")]`).
use super::{Lexeme, Lexer, stripped, unescape};

/// The built-in attributes whose strings name no Rust item and whose name nothing can rebind:
/// rustc rejects a macro or a derive helper used as an attribute under one of them (E0659, or a
/// reserved name). `test`, `derive`, `global_allocator` and every tool path (`rustfmt::…`,
/// `clippy::…`) are not here: a program can bind each to its own macro (checked with rustc
/// 1.99.1), so their strings are read as any helper's.
const BUILT_IN: &[&[u8]] = &[
    b"allow",
    b"warn",
    b"deny",
    b"forbid",
    b"expect",
    b"doc",
    b"inline",
    b"repr",
    b"must_use",
    b"cold",
    b"no_mangle",
    b"ignore",
    b"should_panic",
    b"track_caller",
    b"non_exhaustive",
    b"deprecated",
    b"link",
    b"recursion_limit",
    b"no_main",
    b"cfg",
    b"path",
];

/// What the tokens at this point of an attribute are.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// An attribute's name comes next.
    Name,
    /// A built-in attribute's arguments, or a `cfg_attr` predicate.
    Skip,
    /// Any other attribute's arguments.
    Read,
}

/// Where each string literal of a helper attribute in `text` starts, in order, wherever the
/// attribute is written, a macro's tokens included. One forward pass: a `cfg_attr`'s nesting,
/// however deep, is a stack of the open ones.
pub(super) fn helper_strings(text: &[u8]) -> Vec<usize> {
    let mut found = Vec::new();
    if !text.contains(&b'#') || !text.contains(&b'"') {
        return found;
    }
    let mut tokens = Lexer::new(text)
        .filter(|(_, _, lexeme)| *lexeme != Lexeme::Comment)
        .peekable();
    // Groups open inside the attribute being read, its own brackets included; 0 outside one.
    let mut depth = 0_usize;
    // The depth inside the parentheses of each open `cfg_attr`.
    let mut conditional: Vec<usize> = Vec::new();
    let mut mode = Mode::Name;
    // Whether the last tokens were `#`, or `#!`.
    let mut hash = false;
    while let Some((at, end, lexeme)) = tokens.next() {
        let byte = (lexeme == Lexeme::Punct).then(|| text[at]);
        if depth == 0 {
            if hash && byte == Some(b'[') {
                (depth, mode) = (1, Mode::Name);
                conditional.clear();
            }
            hash = byte == Some(b'#') || (hash && byte == Some(b'!'));
            continue;
        }
        if mode == Mode::Name && !matches!(byte, Some(b',' | b')' | b']' | b'}')) {
            let name = match lexeme {
                Lexeme::Word => stripped(&text[at..end]),
                _ => b"",
            };
            let next = tokens
                .peek()
                .filter(|(_, _, lexeme)| *lexeme == Lexeme::Punct)
                .map(|&(at, ..)| text[at]);
            mode = if name == b"cfg_attr" && next == Some(b'(') {
                conditional.push(depth + 1);
                Mode::Skip
            } else if next != Some(b':') && BUILT_IN.contains(&name) {
                Mode::Skip
            } else {
                Mode::Read
            };
        }
        match byte {
            Some(b'(' | b'[' | b'{') => depth += 1,
            Some(b')' | b']' | b'}') => {
                if conditional.last() == Some(&depth) {
                    conditional.pop();
                    mode = Mode::Read;
                }
                depth -= 1;
            }
            // The next attribute a `cfg_attr` applies.
            Some(b',') if conditional.last() == Some(&depth) => mode = Mode::Name,
            _ if mode == Mode::Read && matches!(lexeme, Lexeme::Str(..)) => found.push(at),
            _ => {}
        }
    }
    found
}

/// Each identifier in the value of the string literal whose text is `body`, as Rust compares
/// names (NFC, a raw identifier without its `r#`), with its offset in `body`. The literal's
/// prefix, delimiters and escapes are not part of its value. A text with an escape Rust does
/// not accept is read as written.
pub(super) fn identifiers(body: &[u8], raw: bool) -> Vec<(usize, String)> {
    let decoded = (!raw && body.contains(&b'\\'))
        .then(|| unescape(body))
        .flatten();
    let (value, sources) = match &decoded {
        Some((value, sources)) => (value.as_slice(), Some(sources)),
        None => (body, None),
    };
    let mut found = Vec::new();
    let mut start = 0;
    for chunk in value.utf8_chunks() {
        let text = chunk.valid();
        let words = text
            .char_indices()
            .filter(|&(_, ch)| !identifier_char(ch))
            .map(|(at, ch)| (at, at + ch.len_utf8()))
            .chain([(text.len(), text.len())]);
        let mut from = 0;
        for (to, next) in words {
            let word = &text[from..to];
            // `r#name` is the identifier `name`.
            let prefix = word == "r"
                && text[to..].strip_prefix('#').is_some_and(|rest| {
                    rest.chars()
                        .next()
                        .is_some_and(|ch| ch == '_' || unicode_ident::is_xid_start(ch))
                });
            if !prefix && let Ok(name) = crate::native_records::lookup("rust", word) {
                let at = start + from;
                found.push((sources.map_or(at, |sources| sources[at]), name));
            }
            from = next;
        }
        start += text.len() + chunk.invalid().len();
    }
    found
}

fn identifier_char(ch: char) -> bool {
    ch == '_' || unicode_ident::is_xid_continue(ch)
}
