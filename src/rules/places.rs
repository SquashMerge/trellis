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
        // A block whose header isn't plain counts with its whole text, and a declaration whose
        // text can't be read is at a place of its own.
        let header = (d.kind == "implementation").then(|| {
            let text = text(d).unwrap_or_default();
            match plain_impl_header(text) {
                Some(header) => (true, hash(&[header.as_bytes()])),
                None => (false, hash(&[text.as_bytes()])),
            }
        });
        let unread = text(d).is_none().then_some(&d.syntax_id);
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
            unread,
        ));
        at.insert(path(&d.ancestors, &d.key), place.clone());
        members.entry(place.clone()).or_default().push(d);
        found.push((d, place, around));
    }
    // `impl` blocks with one header in a module are of one type, so they are one place for
    // what is in them. In a function each can be in a block of its own, which isn't recorded.
    let mut inside: BTreeMap<&[u8], bool> = BTreeMap::new();
    let mut places = BTreeMap::new();
    for (d, place, around) in &found {
        check()?;
        let around = match around {
            Some(around) => inside.get(around.as_slice()).copied().unwrap_or(false),
            None => d.ancestors.is_empty(),
        };
        let alone = around && members[place].len() == 1;
        let one_type = d.kind == "implementation"
            && d.ancestors
                .last()
                .is_none_or(|key| matches!(key.kind.as_str(), "module" | "namespace"));
        inside.insert(place, if one_type { around } else { alone });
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
            // A place has one length, so it can't run into the text.
            let own = hash(&[&place, text(d).unwrap_or_default().as_bytes()]);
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
    hash(&[&serde_json::to_vec(value).expect("strings and numbers")])
}

fn hash(parts: &[&[u8]]) -> Vec<u8> {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
    }
    hash.finalize().to_vec()
}

/// What a Rust `impl` block says before its body, without layout, comments, and a trailing
/// comma before `>` or before the body. `None` unless the header is plain, so that the first
/// brace is certainly the body's: its brackets pair up, which those of most comparisons and
/// shifts don't, and it has no constant in braces, no string or character, no macro call and
/// no `!` right before the body.
fn plain_impl_header(text: &str) -> Option<String> {
    let word = |byte: u8| byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii();
    let source = text.as_bytes();
    let (mut header, mut open, mut gap) = (Vec::new(), Vec::new(), false);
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
        match byte {
            b'"' | b'}' => return None,
            // A lifetime has a name and no closing quote.
            b'\'' => {
                let name = rest[1..].iter().take_while(|b| word(**b)).count();
                if name == 0 || rest.get(name + 1) == Some(&b'\'') {
                    return None;
                }
            }
            b'<' | b'(' | b'[' | b'{' if header.last() == Some(&b'!') => return None,
            b'{' if open.is_empty() => {
                if header.last() == Some(&b',') {
                    header.pop();
                }
                return String::from_utf8(header).ok();
            }
            b'{' => return None,
            b'<' | b'(' | b'[' => open.push(byte),
            // The arrow of `Fn(A) -> B`.
            b'>' if source[..at].ends_with(b"-") => {}
            b'>' | b')' | b']' => {
                let opening = match byte {
                    b'>' => b'<',
                    b')' => b'(',
                    _ => b'[',
                };
                if open.pop() != Some(opening) {
                    return None;
                }
                if byte == b'>' && header.last() == Some(&b',') {
                    header.pop();
                }
            }
            _ => {}
        }
        if gap && word(byte) && header.last().is_some_and(|last| word(*last)) {
            header.push(b' ');
        }
        gap = false;
        header.push(byte);
        at += 1;
    }
    None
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

#[cfg(test)]
mod tests {
    use super::plain_impl_header;

    #[test]
    fn only_a_plain_impl_header_is_read() {
        for (text, header) in [
            ("impl A { fn run() {} }", "impl A"),
            (
                "impl  < T , >\n T2 < T >\tfor\nG<T>{}",
                "impl<T>T2<T>for G<T>",
            ),
            (
                "impl<'a, F: Fn(A) -> &'a u8> T<'a> for F {}",
                "impl<'a,F:Fn(A)->&'a u8>T<'a>for F",
            ),
            (
                "impl A // {\n /* { /* { */ */ where A: B<C<D>>, {}",
                "impl A where A:B<C<D>>",
            ),
            ("impl T for (A,) {}", "impl T for(A,)"),
            (
                "unsafe impl !Send for [u8; N * 2] {}",
                "unsafe impl!Send for[u8;N*2]",
            ),
        ] {
            assert_eq!(plain_impl_header(text).as_deref(), Some(header), "{text}");
        }
        for text in [
            "impl T<{ N }> for A {}",
            "impl T for [u8; (2 > 1) as usize + { 1 }] {}",
            "impl T for [u8; (1 < 2) as usize] {}",
            "impl T for [u8; 8 >> 1] {}",
            "impl T for [u8; f(r#\"a\"}]){\"#)] {}",
            "impl T<'{'> for A {}",
            "impl T<'a'> for A {}",
            "impl T<b'a'> for A {}",
            "impl T<'\\''> for A {}",
            "impl T for ty! { A } {}",
            "impl T for ty!(A,) {}",
            "impl T for ty![A] {}",
            "impl T for ! {}",
            "impl T for A } {}",
            "impl A",
            "impl /* {",
            "impl '",
            "",
        ] {
            assert_eq!(plain_impl_header(text), None, "{text}");
        }
    }
}
