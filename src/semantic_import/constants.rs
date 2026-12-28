//! #2016: which plain calls to a `const` that holds a function are proved, by what its file says.
use super::TargetCallable;
use crate::native_evidence as native;
use anyhow::Result;
use std::{collections::BTreeMap, ops::Range};

/// The eligible `const`s of one JavaScript or TypeScript document, by syntax ID.
pub(super) type FunctionConstants = BTreeMap<String, TargetCallable>;

/// The calls to each function `const` of `document` that can be `direct`. A `const` that no
/// such call can prove has no entry.
///
/// Another file reaches the `const` only through an export. Code can replace one where the text
/// has `exports`; then a call in the file itself isn't proved either when the `const` is declared
/// with `export`, since TypeScript can turn it into a call of `exports.f`. Without an `export`
/// the file can be a script, whose names TypeScript mixes up with those of other scripts.
pub(super) fn function_constants<'a>(
    document: &native::DocumentKey,
    declarations: Vec<&'a native::Declaration>,
    references: impl Iterator<Item = &'a native::Reference>,
    text: &[u8],
) -> Result<FunctionConstants> {
    let constants = crate::closures::function_constants(declarations.clone(), text);
    if constants.is_empty() {
        return Ok(BTreeMap::new());
    }
    let entries = |callable: &dyn Fn(&native::Declaration) -> Option<TargetCallable>| {
        constants
            .iter()
            .filter_map(|constant| Some((constant.syntax_id.clone(), callable(constant)?)))
            .collect()
    };
    if !contains(text, b"exports") {
        let exports = contains(text, b"export")
            && (names_an_export(&declarations, references, text)
                || FileExports::read(document, text)?.any);
        let callable = if exports {
            TargetCallable::FunctionConstant
        } else {
            TargetCallable::OwnFileConstant
        };
        return Ok(entries(&|_| Some(callable)));
    }
    let own = Some(TargetCallable::OwnFileConstant);
    if !has_export_word(text) {
        return Ok(entries(&|_| own));
    }
    let exports = FileExports::read(document, text)?;
    Ok(entries(&|constant| {
        own.filter(|_| !exports.declares(&constant.range))
    }))
}

fn contains(text: &[u8], word: &[u8]) -> bool {
    text.windows(word.len()).any(|found| found == word)
}

/// Whether `text` has `export` other than in `exports`.
fn has_export_word(text: &[u8]) -> bool {
    text.windows(6)
        .enumerate()
        .any(|(at, found)| found == b"export" && text.get(at + 6) != Some(&b's'))
}

/// Whether a measured declaration or name directly after an `export` shows that the file has a
/// file-level one, as in `export const f` and `export default f`. This answers for most files
/// without parsing them again.
fn names_an_export<'a>(
    declarations: &[&native::Declaration],
    mut references: impl Iterator<Item = &'a native::Reference>,
    text: &[u8],
) -> bool {
    // An `export` in `declare global { … }` is not the file's, and that block declares nothing.
    if contains(text, b"global") {
        return false;
    }
    let file = declarations
        .iter()
        .find(|d| d.kind == "module" && d.ancestors.is_empty());
    declarations
        .iter()
        .any(|d| d.ancestors.is_empty() && after_export(text, d.range.start))
        || file.is_some_and(|file| {
            references
                .any(|r| r.owner_syntax_id == file.syntax_id && after_export(text, r.range.start))
        })
}

/// Whether only keywords are between the code at `start` and an `export` that begins its line.
/// A comment can't be: its end would be between them, or its start before the `export`.
fn after_export(text: &[u8], start: usize) -> bool {
    const BETWEEN: [&[u8]; 7] = [
        b"const",
        b"let",
        b"var",
        b"default",
        b"declare",
        b"abstract",
        b"async",
    ];
    let mut before = &text[..start.min(text.len())];
    loop {
        let trimmed = before.trim_ascii_end();
        if trimmed.len() == before.len() {
            return false;
        }
        if let Some(line) = trimmed.strip_suffix(b"export") {
            let indent = line.iter().rev().take_while(|byte| **byte != b'\n');
            return indent.into_iter().all(u8::is_ascii_whitespace);
        }
        let Some(rest) = BETWEEN.iter().find_map(|word| trimmed.strip_suffix(*word)) else {
            return false;
        };
        before = rest;
    }
}

/// The file-level `export`s of a file, from its syntax tree.
struct FileExports {
    any: bool,
    /// The `const`, `let` and `var` declarations written directly after an `export`.
    variables: Vec<Range<usize>>,
    /// A syntax error can hide an `export`.
    unread: bool,
}

impl FileExports {
    fn read(document: &native::DocumentKey, text: &[u8]) -> Result<Self> {
        let mut found = Self {
            any: false,
            variables: Vec::new(),
            unread: true,
        };
        let mut parser = crate::measured_parse::parser();
        parser.set_language(&if document.language == "typescript" {
            crate::indexer_ts::grammar(&document.path)
        } else {
            tree_sitter_javascript::LANGUAGE.into()
        })?;
        let Some(tree) = parser.parse(text, None) else {
            return Ok(found);
        };
        found.unread = tree.root_node().has_error();
        let mut cursor = tree.walk();
        for statement in tree.root_node().named_children(&mut cursor) {
            if statement.kind() != "export_statement" {
                continue;
            }
            found.any = true;
            found.variables.extend(
                statement
                    .child_by_field_name("declaration")
                    .filter(|d| d.kind() == "lexical_declaration")
                    .map(|d| d.byte_range()),
            );
        }
        Ok(found)
    }

    /// Whether the declaration at `range` may be written directly with `export`.
    fn declares(&self, range: &native::Range) -> bool {
        self.unread
            || self
                .variables
                .iter()
                .any(|around| around.start <= range.start && range.end <= around.end)
    }
}
