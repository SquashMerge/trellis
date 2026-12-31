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

/// #2059: whether a use of the variable `declaration` in its own file, and one in another file, can
/// only run its one body, as [`callable_of`] says for the calls to it. `tree` is its file's, and
/// a file that is too large for one says neither.
pub(crate) fn runs_one_constant(
    declaration: &native::Declaration,
    declarations: &[native::Declaration],
    text: &[u8],
    tree: &mut crate::indexer_ts::LateTree,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<[bool; 2]> {
    let document = &declaration.document;
    if !declaration.is_js_const() {
        return Ok([false; 2]);
    }
    let mut unread = false;
    let constants = constants_with(declarations.iter().collect(), text, |constants| {
        let tree = tree.get(document, text, check)?;
        unread = tree.is_none();
        Ok(tree.map_or_else(
            || FileExports::unread(constants),
            |tree| FileExports::of(tree, constants),
        ))
    })?;
    if unread {
        return Ok([false; 2]);
    }
    let runs = match callable_of(&constants, declaration) {
        TargetCallable::FunctionConstant => [true, true],
        TargetCallable::OwnFileConstant => [true, false],
        _ => return Ok([false; 2]),
    };
    let ambient = tree.ambient_ranges(document, text, check)?;
    let declared = super::declares_only(declaration, text, &ambient);
    Ok(runs.map(|runs| runs && !declared))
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
/// the file can be a script, whose names TypeScript mixes up with those of other scripts. Only
/// the syntax tree says what is an `export`, so a file with such a `const` and that word is
/// parsed again.
pub(super) fn function_constants(
    document: &native::DocumentKey,
    declarations: Vec<&native::Declaration>,
    text: &[u8],
) -> Result<FunctionConstants> {
    constants_with(declarations, text, |constants| {
        FileExports::read(document, text, constants)
    })
}

/// [`function_constants`] with the file's exports from `read`, asked only if they matter.
fn constants_with(
    declarations: Vec<&native::Declaration>,
    text: &[u8],
    read: impl FnOnce(&[&native::Declaration]) -> Result<FileExports>,
) -> Result<FunctionConstants> {
    let constants = crate::closures::function_constants(declarations, text);
    if constants.is_empty() {
        return Ok(Rc::default());
    }
    let exports = if has_export_word(text) {
        read(&constants)?
    } else {
        FileExports {
            any: false,
            declared: vec![false; constants.len()],
        }
    };
    let replaceable = text.windows(7).any(|word| word == b"exports");
    let callable = if exports.any && !replaceable {
        TargetCallable::FunctionConstant
    } else {
        TargetCallable::OwnFileConstant
    };
    let mut entries = Vec::with_capacity(constants.len());
    for (constant, declared) in constants.iter().zip(exports.declared) {
        if !(replaceable && declared) {
            entries.push((constant.range.start, constant.range.end, callable));
        }
    }
    Ok(entries.into())
}

/// Whether `text` has `export` other than in `exports`.
fn has_export_word(text: &[u8]) -> bool {
    text.windows(6)
        .enumerate()
        .any(|(at, found)| found == b"export" && text.get(at + 6) != Some(&b's'))
}

/// The file-level `export`s of a file, from its syntax tree.
struct FileExports {
    any: bool,
    /// For each constant, whether its declaration is written directly after an `export`.
    declared: Vec<bool>,
}

impl FileExports {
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
        #[cfg(feature = "test-support")]
        super::work::note_export_parse(&document.path);
        Ok(match parser.parse(text, None) {
            Some(tree) => Self::of(&tree, constants),
            None => Self::unread(constants),
        })
    }

    /// An unreadable file may export every constant that way, and shows no `export`.
    fn unread(constants: &[&native::Declaration]) -> Self {
        Self {
            any: false,
            declared: vec![true; constants.len()],
        }
    }

    fn of(tree: &tree_sitter::Tree, constants: &[&native::Declaration]) -> Self {
        if tree.root_node().has_error() {
            return Self::unread(constants);
        }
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
        found
    }
}
