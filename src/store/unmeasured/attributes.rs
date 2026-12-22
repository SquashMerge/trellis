//! #1813: the names a Rust text's helper-attribute strings spell. A derive or an attribute
//! macro may read such a string as code (`#[serde(deserialize_with = "module::function")]`).
use super::{Lexeme, Lexer, stripped};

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

/// The value of a non-raw literal, `"…"`, `b"…"` or `c"…"` by its first byte `kind`, with the
/// offset in `body` each byte of it comes from, or `None` where rustc rejects the literal
/// (checked against rustc 1.99.1 case by case in `rust_escapes.txt`).
pub(super) fn decode(body: &[u8], kind: u8) -> Option<(Vec<u8>, Vec<usize>)> {
    if kind == b'b' && !body.is_ascii() {
        return None;
    }
    let mut value = Vec::with_capacity(body.len());
    let mut sources = Vec::with_capacity(body.len());
    let mut i = 0;
    while let Some(&byte) = body.get(i) {
        let start = i;
        i += 1;
        let mut utf8 = [0; 4];
        let decoded: &[u8] = match byte {
            b'\\' => {
                let escape = *body.get(i)?;
                i += 1;
                match escape {
                    b'n' => b"\n",
                    b'r' => b"\r",
                    b't' => b"\t",
                    b'0' => b"\0",
                    b'\\' | b'\'' | b'"' => &body[i - 1..i],
                    b'x' => {
                        let hex = |at: usize| char::from(*body.get(at)?).to_digit(16);
                        let code = u8::try_from(hex(i)? * 16 + hex(i + 1)?).ok()?;
                        if kind == b'"' && !code.is_ascii() {
                            return None;
                        }
                        i += 2;
                        utf8[0] = code;
                        &utf8[..1]
                    }
                    b'u' if kind != b'b' && body.get(i) == Some(&b'{') => {
                        let close = i + body[i..].iter().position(|&byte| byte == b'}')?;
                        let (mut code, mut digits) = (0, 0);
                        for &digit in &body[i + 1..close] {
                            // An underscore separates digits but cannot come first.
                            if digit != b'_' || digits == 0 {
                                code = code * 16 + char::from(digit).to_digit(16)?;
                                digits += 1;
                                if digits > 6 {
                                    return None;
                                }
                            }
                        }
                        i = close + 1;
                        char::from_u32(code)
                            .filter(|_| digits > 0)?
                            .encode_utf8(&mut utf8)
                            .as_bytes()
                    }
                    // A continuation skips the newline and only these after it.
                    b'\n' | b'\r' if escape == b'\n' || body.get(i) == Some(&b'\n') => {
                        while matches!(body.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                            i += 1;
                        }
                        b""
                    }
                    _ => return None,
                }
            }
            // Rust reads a CRLF as a newline, and accepts no other carriage return.
            b'\r' if body.get(i) == Some(&b'\n') => b"",
            b'\r' => return None,
            _ => &body[start..i],
        };
        if kind == b'c' && decoded == b"\0" {
            return None;
        }
        value.extend(decoded);
        sources.extend((start..).take(decoded.len()));
    }
    Some((value, sources))
}

/// Each identifier in the value of the string literal whose text is `body`, as Rust compares
/// names (NFC, a raw identifier without its `r#`), with its offset in `body`. `kind` is a
/// non-raw literal's first byte. The literal's prefix, delimiters and escapes are not part of
/// its value. A literal Rust rejects is read as written.
pub(super) fn identifiers(body: &[u8], kind: Option<u8>) -> Vec<(usize, String)> {
    let decoded = kind
        .filter(|_| body.contains(&b'\\'))
        .and_then(|kind| decode(body, kind));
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
