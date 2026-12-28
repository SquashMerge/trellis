//! #2016: which plain calls to a `const` that holds a function are proved, by what its file says.
use super::TargetCallable;
use crate::native_evidence as native;
use anyhow::Result;
use std::rc::Rc;

/// The start and end of each eligible `const` of one JavaScript or TypeScript document, in source
/// order, with the calls to it that can be `direct`. One that no such call can prove isn't here.
pub(super) type FunctionConstants = Rc<[(usize, usize, TargetCallable)]>;

/// What `declaration` is for the calls to it.
pub(super) fn callable_of(
    constants: &FunctionConstants,
    declaration: &native::Declaration,
) -> TargetCallable {
    let range = (declaration.range.start, declaration.range.end);
    constants
        .binary_search_by_key(&range, |(start, end, _)| (*start, *end))
        .map_or(TargetCallable::Other, |at| constants[at].2)
}

/// The most bytes that [`function_constants`] keeps for a document with these declarations.
pub(super) fn retained_bytes(declarations: &[native::Declaration]) -> u64 {
    match declarations.iter().filter(|d| d.is_js_const()).count() {
        0 => 0,
        // The `Rc`'s strong and weak counts are beside the entries.
        constants => {
            (constants * size_of::<(usize, usize, TargetCallable)>() + 2 * size_of::<usize>())
                as u64
        }
    }
}

/// The most bytes of the lists that [`function_constants`] needs while it runs: two of the
/// declarations, one to sort them and a growing one of those around the current one, and two
/// growing ones of its constants. The syntax tree is not in it, as elsewhere in the join.
pub(super) fn scratch_bytes(declarations: usize) -> u64 {
    let lists = 6 * declarations * size_of::<&native::Declaration>();
    let constants = 4 * declarations * size_of::<(usize, usize, TargetCallable)>();
    (lists + constants + 512) as u64
}

/// The calls to each function `const` of `document` that can be `direct`.
///
/// Another file reaches the `const` only through an export. Code can replace one where the text
/// has `exports`; then a call in the file itself isn't proved either when the `const` is declared
/// with `export`, since TypeScript can turn it into a call of `exports.f`. Without an `export`
/// the file can be a script, whose names TypeScript mixes up with those of other scripts.
///
/// `parsed` says whether the file was measured without a syntax error. With one, neither the
/// tree nor the text shows which `export` belongs to the file.
pub(super) fn function_constants<'a>(
    document: &native::DocumentKey,
    declarations: Vec<&'a native::Declaration>,
    references: impl Iterator<Item = &'a native::Reference>,
    text: &[u8],
    parsed: bool,
) -> Result<FunctionConstants> {
    let constants = crate::closures::function_constants(declarations.clone(), text);
    let entries = |callable, kept: &dyn Fn(usize) -> bool| -> FunctionConstants {
        let mut entries = Vec::with_capacity(constants.len());
        entries.extend(
            constants
                .iter()
                .enumerate()
                .filter(|(at, _)| kept(*at))
                .map(|(_, constant)| (constant.range.start, constant.range.end, callable)),
        );
        entries.into()
    };
    if constants.is_empty() {
        return Ok(Rc::default());
    }
    if !contains(text, b"exports") {
        let exports = parsed
            && contains(text, b"export")
            && (shows_an_export(&declarations, references, text)
                || FileExports::read(document, text, &constants)?.any);
        let callable = if exports {
            TargetCallable::FunctionConstant
        } else {
            TargetCallable::OwnFileConstant
        };
        return Ok(entries(callable, &|_| true));
    }
    if !has_export_word(text) {
        return Ok(entries(TargetCallable::OwnFileConstant, &|_| true));
    }
    if !parsed {
        // Any of them may be declared with `export`.
        return Ok(Rc::default());
    }
    let exports = FileExports::read(document, text, &constants)?;
    Ok(entries(TargetCallable::OwnFileConstant, &|at| {
        !exports.declared[at]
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

/// Whether a file-level declaration or name shows that a file without a syntax error has a
/// file-level `export`, as in `export const f` and `export default f`. This answers for most
/// files without parsing them again.
fn shows_an_export<'a>(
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
        .any(|d| d.ancestors.is_empty() && follows_an_export(text, d.range.start))
        || file.is_some_and(|file| {
            references.any(|r| {
                r.owner_syntax_id == file.syntax_id && follows_an_export(text, r.range.start)
            })
        })
}

/// Whether an `export` and only keywords are before `start` on its line. That `export` is no
/// property name: after one, as in `value.export`, the grammar needs an operator or a new line
/// before the next word. A comment can't be between them, since its end isn't one of the words.
fn follows_an_export(text: &[u8], start: usize) -> bool {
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
        let spaces = before
            .iter()
            .rev()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        if spaces == 0 {
            return false;
        }
        before = &before[..before.len() - spaces];
        if before.ends_with(b"export") {
            return true;
        }
        let Some(rest) = BETWEEN.iter().find_map(|word| before.strip_suffix(*word)) else {
            return false;
        };
        before = rest;
    }
}

/// The file-level `export`s of a file, from its syntax tree.
struct FileExports {
    any: bool,
    /// For each constant, whether its declaration is written directly after an `export`.
    declared: Vec<bool>,
}

impl FileExports {
    /// An unreadable file may export every constant that way, and shows no `export`.
    fn read(
        document: &native::DocumentKey,
        text: &[u8],
        constants: &[&native::Declaration],
    ) -> Result<Self> {
        let mut parser = crate::measured_parse::parser();
        parser.set_language(&if document.language == "typescript" {
            crate::indexer_ts::grammar(&document.path)
        } else {
            tree_sitter_javascript::LANGUAGE.into()
        })?;
        let tree = parser.parse(text, None);
        let Some(tree) = tree.filter(|tree| !tree.root_node().has_error()) else {
            return Ok(Self {
                any: false,
                declared: vec![true; constants.len()],
            });
        };
        let mut found = Self {
            any: false,
            declared: vec![false; constants.len()],
        };
        let mut cursor = tree.walk();
        for statement in tree.root_node().named_children(&mut cursor) {
            if statement.kind() != "export_statement" {
                continue;
            }
            found.any = true;
            let declaration = statement.child_by_field_name("declaration");
            let Some(around) = declaration.filter(|d| d.kind() == "lexical_declaration") else {
                continue;
            };
            let first = constants.partition_point(|c| c.range.start < around.start_byte());
            for (at, constant) in constants.iter().enumerate().skip(first) {
                if constant.range.end > around.end_byte() {
                    break;
                }
                found.declared[at] = true;
            }
        }
        Ok(found)
    }
}
