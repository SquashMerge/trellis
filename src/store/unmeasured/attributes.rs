//! #1813: which string literals of a Rust text are a helper attribute's, so a derive or an
//! attribute macro may read them as code (`#[serde(deserialize_with = "module::function")]`).
use super::{Lexeme, Lexer, stripped};
use std::collections::BTreeSet;

/// The built-in attributes, whose strings name no Rust item: rules.md's list of those that bind
/// no name, and `cfg`, `path`, `test` and `derive`. No macro can take one of these names.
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
    b"global_allocator",
    b"cfg",
    b"path",
    b"test",
    b"derive",
];

/// How many `cfg_attr` levels are read; a deeper one is judged as a helper attribute.
const NESTING: usize = 8;

type Token = (usize, usize, Lexeme);

/// Where each string literal of a helper attribute in `text` starts, wherever the attribute is
/// written, a macro's tokens included.
pub(super) fn helper_strings(text: &[u8]) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    if !text.contains(&b'#') || !text.contains(&b'"') {
        return found;
    }
    let tokens: Vec<Token> = Lexer::new(text)
        .filter(|(_, _, lexeme)| *lexeme != Lexeme::Comment)
        .collect();
    let mut at = 0;
    while at < tokens.len() {
        let mut open = at + 1;
        if punct(text, &tokens, at) == Some(b'#') {
            open += usize::from(punct(text, &tokens, open) == Some(b'!'));
            if punct(text, &tokens, open) == Some(b'[') {
                let close = group_end(text, &tokens, open);
                judge(text, &tokens[open + 1..close], &mut found);
                at = close;
                continue;
            }
        }
        at += 1;
    }
    found
}

fn punct(text: &[u8], tokens: &[Token], at: usize) -> Option<u8> {
    tokens
        .get(at)
        .filter(|(_, _, lexeme)| *lexeme == Lexeme::Punct)
        .map(|&(from, ..)| text[from])
}

/// The index of the token closing the group opened at `open`, or the end of the tokens.
fn group_end(text: &[u8], tokens: &[Token], open: usize) -> usize {
    let mut depth = 0_usize;
    for at in open..tokens.len() {
        match punct(text, tokens, at) {
            Some(b'(' | b'[' | b'{') => depth += 1,
            Some(b')' | b']' | b'}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return at;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// Add the strings of the attribute whose tokens, without its brackets, are `attribute`.
fn judge(text: &[u8], attribute: &[Token], found: &mut BTreeSet<usize>) {
    let mut pending = vec![(attribute, 0)];
    while let Some((tokens, depth)) = pending.pop() {
        let name = match tokens.first() {
            Some(&(from, to, Lexeme::Word)) if punct(text, tokens, 1) != Some(b':') => {
                stripped(&text[from..to])
            }
            _ => b"",
        };
        let path = tokens
            .iter()
            .take_while(|(from, _, lexeme)| *lexeme == Lexeme::Word || text[*from] == b':')
            .count();
        let tool = path > 1
            && tokens[0].2 == Lexeme::Word
            && matches!(&text[tokens[0].0..tokens[0].1], b"rustfmt" | b"clippy");
        if tool || BUILT_IN.contains(&name) {
            continue;
        }
        let grouped = punct(text, tokens, 1) == Some(b'(');
        if grouped && depth < NESTING && matches!(name, b"cfg_attr" | b"unsafe") {
            // `cfg_attr(predicate, attribute, …)` applies each attribute after its predicate;
            // `unsafe(attribute)` is the attribute.
            let inner = &tokens[2..group_end(text, tokens, 1)];
            let mut parts = Vec::new();
            let (mut from, mut at) = (0, 0);
            while at < inner.len() {
                match punct(text, inner, at) {
                    Some(b'(' | b'[' | b'{') => at = group_end(text, inner, at),
                    Some(b',') => {
                        parts.push(&inner[from..at]);
                        from = at + 1;
                    }
                    _ => {}
                }
                at += 1;
            }
            parts.push(&inner[from..]);
            let skip = usize::from(name == b"cfg_attr");
            pending.extend(parts.into_iter().skip(skip).map(|part| (part, depth + 1)));
            continue;
        }
        found.extend(
            tokens
                .iter()
                .filter(|(_, _, lexeme)| matches!(lexeme, Lexeme::Str(..)))
                .map(|&(at, ..)| at),
        );
    }
}
