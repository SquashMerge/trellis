//! #1908: where each declaration of a document is written. Two worktrees have no SID in
//! common, since each has its own source set, so a rules diff pairs their declarations by this.
use crate::{
    native_records::{Declaration, Key},
    references::DocumentInput,
};
use anyhow::Result;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The place of one declaration, in any worktree. Each part is a digest that contains the
/// file's language and path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Place {
    /// The kind and name of the declaration and of each one around it, with what else tells
    /// some of them apart: a Java method's signature, a Rust `impl` block's header, and
    /// whether a TypeScript function ends as one with a body does. A position is no part of it.
    pub(super) place: String,
    /// Whether it is the only declaration at `place`, and each one around it is at its own.
    pub(super) alone: bool,
    /// `place`, the declaration's own text, and its number among those that have both.
    pub(super) text: String,
}

/// The places of one document's declarations, by SID.
pub(crate) type Places = BTreeMap<String, Place>;

/// `base`'s declarations that `head` has too, by SID, with the SID there. Each side lists its
/// documents.
pub(super) fn pairs<'a>(
    base: &'a [Arc<Places>],
    head: &'a [Arc<Places>],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<BTreeMap<&'a str, &'a str>> {
    let (mut alone, mut text) = (BTreeMap::new(), BTreeMap::new());
    for (sid, place) in head.iter().flat_map(|places| places.iter()) {
        check()?;
        if place.alone {
            alone.insert(place.place.as_str(), sid.as_str());
        }
        text.insert(place.text.as_str(), sid.as_str());
    }
    let mut pairs = BTreeMap::new();
    for (sid, place) in base.iter().flat_map(|places| places.iter()) {
        check()?;
        let there = place
            .alone
            .then(|| alone.get(place.place.as_str()))
            .flatten();
        if let Some(there) = there.or_else(|| text.get(place.text.as_str())) {
            pairs.insert(sid.as_str(), *there);
        }
    }
    Ok(pairs)
}

/// The places of the declarations `wanted`, by SID. Every declaration of `doc` counts for what
/// is alone and how those with one text are numbered.
pub(super) fn places(
    doc: &DocumentInput,
    wanted: &BTreeSet<&str>,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Places> {
    if wanted.is_empty() {
        return Ok(BTreeMap::new());
    }
    let text = |d: &Declaration| doc.file.text.get(d.range.start..d.range.end);
    let mut ordered: Vec<&Declaration> = doc.declarations.iter().collect();
    ordered.sort_by_key(|d| d.ancestors.len());
    // The place at each path of keys, positions included.
    let mut at: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    let mut members: BTreeMap<Vec<u8>, Vec<&Declaration>> = BTreeMap::new();
    let mut found = Vec::with_capacity(ordered.len());
    for d in ordered {
        check()?;
        let around = d
            .ancestors
            .split_last()
            .map(|(last, rest)| path(rest, last));
        let around = around.and_then(|path| at.get(&path)).cloned();
        let header = (d.kind == "implementation").then(|| text(d).map(impl_header));
        // An overload's signature that ends in a type's brace only counts as one more at the
        // implementation's place.
        let body = (d.document.language == "typescript"
            && matches!(d.kind.as_str(), "function" | "method" | "constructor"))
        .then(|| text(d).is_some_and(|text| text.ends_with('}')));
        let place = digest(&(
            (&d.document.language, &d.document.path),
            &around,
            (&d.key.kind, &d.key.name, &d.key.signature),
            header,
            body,
        ));
        at.insert(path(&d.ancestors, &d.key), place.clone());
        members.entry(place.clone()).or_default().push(d);
        found.push((d, place, around));
    }
    // Blocks with one header are one place for what is in them (`impl` blocks of one type).
    let mut inside: BTreeMap<&[u8], bool> = BTreeMap::new();
    let mut places = BTreeMap::new();
    for (d, place, around) in &found {
        check()?;
        let around = match around {
            Some(around) => inside.get(around.as_slice()).copied().unwrap_or(false),
            None => d.ancestors.is_empty(),
        };
        let alone = around && members[place].len() == 1;
        inside.insert(
            place,
            if d.kind == "implementation" {
                around
            } else {
                alone
            },
        );
        if wanted.contains(d.syntax_id.as_str()) {
            let known = Place {
                place: hex::encode(place),
                alone,
                text: String::new(),
            };
            places.insert(d.syntax_id.clone(), known);
        }
    }
    for (place, mut same) in members {
        if !same.iter().any(|d| places.contains_key(&d.syntax_id)) {
            continue;
        }
        same.sort_by_key(|d| (d.range.start, d.range.end));
        let mut numbers: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
        for d in same {
            check()?;
            // Text that can't be read is like no other's.
            let own = match text(d) {
                Some(text) => digest(&(&place, text)),
                None => digest(&(&place, &d.syntax_id, "unread")),
            };
            let number = numbers.entry(own.clone()).or_default();
            if let Some(known) = places.get_mut(&d.syntax_id) {
                known.text = hex::encode(digest(&(&own, *number)));
            }
            *number += 1;
        }
    }
    Ok(places)
}

fn path(ancestors: &[Key], key: &Key) -> Vec<u8> {
    serde_json::to_vec(&(ancestors, key)).expect("native key serialization")
}

fn digest(value: &impl Serialize) -> Vec<u8> {
    let bytes = serde_json::to_vec(value).expect("strings and numbers");
    Sha256::digest(bytes).to_vec()
}

/// What a Rust `impl` block says before its body, without layout, comments and trailing
/// commas. A brace inside brackets is a constant's, as in `impl T<{ N }> for A {`.
fn impl_header(text: &str) -> String {
    let word = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii();
    let source = text.as_bytes();
    let mut header: Vec<u8> = Vec::new();
    let (mut brackets, mut braces, mut gap) = (0usize, 0usize, false);
    let mut at = 0;
    while let Some(&byte) = source.get(at) {
        let rest = &source[at..];
        let blank = if rest.starts_with(b"//") {
            rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())
        } else if rest.starts_with(b"/*") {
            block_comment(rest)
        } else {
            usize::from(byte.is_ascii_whitespace())
        };
        if blank > 0 {
            gap = true;
            at += blank;
            continue;
        }
        // A quoted text or character is taken whole. A lifetime has no closing quote.
        let whole = match byte {
            b'"' => quoted(rest),
            b'\'' if rest.get(1) == Some(&b'\\') => quoted(rest),
            b'\'' if rest.get(2) == Some(&b'\'') => 3,
            _ => 1,
        };
        if whole == 1 {
            match byte {
                b'{' if brackets == 0 && braces == 0 => break,
                b'{' => braces += 1,
                b'}' => braces = braces.saturating_sub(1),
                _ if braces > 0 => {}
                b'<' | b'(' | b'[' => brackets += 1,
                b'>' if header.last() == Some(&b'-') => {}
                b'>' | b')' | b']' => {
                    brackets = brackets.saturating_sub(1);
                    if byte == b'>' && header.last() == Some(&b',') {
                        header.pop();
                    }
                }
                _ => {}
            }
        }
        if gap && word(byte) && header.last().is_some_and(|last| word(*last)) {
            header.push(b' ');
        }
        gap = false;
        header.extend(&rest[..whole]);
        at += whole;
    }
    if header.last() == Some(&b',') {
        header.pop();
    }
    String::from_utf8_lossy(&header).into_owned()
}

/// The length of the block comment that `rest` starts with; they nest.
fn block_comment(rest: &[u8]) -> usize {
    let (mut depth, mut at) = (0usize, 0);
    while at < rest.len() {
        if rest[at..].starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else if rest[at..].starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    rest.len()
}

/// The length of the quoted text that `rest` starts with.
fn quoted(rest: &[u8]) -> usize {
    let mut at = 1;
    while at < rest.len() {
        match rest[at] {
            b'\\' => at += 2,
            byte if byte == rest[0] => return at + 1,
            _ => at += 1,
        }
    }
    rest.len()
}

#[cfg(test)]
mod tests {
    use super::impl_header;

    #[test]
    fn an_impl_header_ends_at_its_body() {
        for (text, header) in [
            ("impl A { fn run() {} }", "impl A"),
            (
                "impl  < T , >\n T2 < T >\tfor\nG<T>{}",
                "impl<T>T2<T>for G<T>",
            ),
            ("impl T<{ N > 1 }> for A {}", "impl T<{N>1}>for A"),
            (
                "impl T<'{', '\\'', \"} {\"> for A {}",
                "impl T<'{','\\'',\"} {\">for A",
            ),
            (
                "impl<'a, F: Fn() -> &'a u8> T for F {}",
                "impl<'a,F:Fn()->&'a u8>T for F",
            ),
            ("impl T for [u8; { 1 + 1 }] {}", "impl T for[u8;{1+1}]"),
            (
                "impl A // {\n /* { /* { */ */ where A: B, {}",
                "impl A where A:B",
            ),
            ("impl T for (A,) {}", "impl T for(A,)"),
            // Not a whole block: nothing is out of bounds.
            ("impl A", "impl A"),
            ("impl \"\\", "impl\"\\"),
            ("impl /* {", "impl"),
            ("", ""),
        ] {
            assert_eq!(impl_header(text), header, "{text}");
        }
    }
}
