//! What a package's `__init__.py` does with each name (#1956).
//!
//! `from P import n` gets `P`'s attribute `n` or, without one, the submodule `P.n`. This
//! reader decides which only from the initializer's syntax, and only by allow lists: a name
//! read in a listed position binds nothing, a listed top-level statement binds its name, and
//! a name in any other position, or below a node kind not listed here, proves nothing.
use super::super::*;
use super::charge;

/// Words that can bind a name the syntax does not show, or answer for a missing one.
const DYNAMIC: [&str; 9] = [
    "globals",
    "locals",
    "vars",
    "exec",
    "eval",
    "setattr",
    "__dict__",
    "__path__",
    "__getattr__",
];

/// Where one name stands in the initializer. Reads are not recorded.
#[derive(Default)]
struct Uses {
    /// A top-level statement binds it to something other than the submodule.
    bound: bool,
    /// `from . import n`: the submodule, unless something else binds the name.
    submodule: bool,
    /// Part of an import's module path, which can load the submodule.
    path: bool,
    /// Any other position that is not a read.
    other: bool,
}

#[derive(Clone, Copy)]
enum Use {
    Read,
    Bound,
    Submodule,
    Path,
    Other,
}

/// How a subtree is read.
#[derive(Clone, Copy)]
enum Mode {
    /// Statements; `top` outside every block, function and class.
    Statement { top: bool },
    /// An expression whose value is only read.
    Read,
    /// The target of an assignment, a loop or a deletion.
    Target,
    /// Parameters: names, with defaults and annotations that are read.
    Parameters,
    /// Everything else.
    Other,
}

/// One initializer's names. `None` when the file proves nothing about any name.
pub(super) struct Initializer(Option<BTreeMap<String, Uses>>);

impl Initializer {
    /// Whether nothing in the initializer can make `name` other than the submodule.
    pub(super) fn leaves_submodule(&self, name: &str) -> bool {
        // Python sets names such as `__file__` on every package itself.
        let dunder = name.starts_with("__") && name.ends_with("__");
        !dunder
            && self.0.as_ref().is_some_and(|names| {
                names
                    .get(name)
                    .is_none_or(|uses| !uses.bound && !uses.other)
            })
    }

    /// Whether top-level statements, and nothing else, bind `name`.
    pub(super) fn binds(&self, name: &str) -> bool {
        self.0
            .as_ref()
            .and_then(|names| names.get(name))
            .is_some_and(|uses| uses.bound && !uses.submodule && !uses.path && !uses.other)
    }

    pub(super) fn read(
        doc: &DocumentInput,
        root: Node<'_>,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        if root.has_error() || !plain_text(&doc.file.text) {
            return Ok(Self(None));
        }
        let folder = doc.key.path.rsplit('/').nth(1).unwrap_or("");
        let mut reader = Reader {
            doc,
            folder,
            names: BTreeMap::new(),
            opaque: false,
            work,
        };
        let mut pending = vec![(root, Mode::Statement { top: true }, 0usize)];
        let mut visits = 0usize;
        while let Some((node, mode, depth)) = pending.pop() {
            check()?;
            visits += 1;
            if visits > VISITS || depth > DEPTH {
                return Ok(Self(None));
            }
            reader.visit(node, mode, depth, &mut pending, check)?;
            if reader.opaque {
                return Ok(Self(None));
            }
        }
        Ok(Self(Some(reader.names)))
    }
}

/// Whether the parser and Python read the same text: UTF-8 without another declared encoding
/// (PEP 263), and no lone carriage return, which ends a line only for Python.
fn plain_text(text: &str) -> bool {
    let lone_return = text
        .bytes()
        .zip(text.bytes().skip(1).chain([0]))
        .any(|(byte, next)| byte == b'\r' && next != b'\n');
    !lone_return
        && text.lines().take(2).all(|line| {
            let line = line.trim_start_matches(['\u{feff}', ' ', '\t', '\u{c}']);
            !line.starts_with('#')
                || line.match_indices("coding").all(|(at, word)| {
                    let Some(name) = line[at + word.len()..].strip_prefix([':', '=']) else {
                        return true;
                    };
                    let name: String = name
                        .trim_start_matches([' ', '\t'])
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                        .collect();
                    matches!(
                        name.to_ascii_lowercase().as_str(),
                        "" | "utf-8" | "utf_8" | "utf8"
                    )
                })
        })
}

struct Reader<'a> {
    doc: &'a DocumentInput,
    /// The package's own directory name.
    folder: &'a str,
    names: BTreeMap<String, Uses>,
    /// Something here can bind names the syntax does not show.
    opaque: bool,
    work: &'a mut Work,
}

impl Reader<'_> {
    fn note(
        &mut self,
        node: Node<'_>,
        found: Use,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let spelling = text(self.doc, node);
        charge(spelling.len() + 1, self.work, check)?;
        let Ok(name) = crate::native_evidence::lookup("python", spelling) else {
            self.opaque = true;
            return Ok(());
        };
        if DYNAMIC.contains(&name.as_str()) {
            self.opaque = true;
        }
        if matches!(found, Use::Read) {
            return Ok(());
        }
        let uses = self.names.entry(name).or_default();
        match found {
            Use::Read => {}
            Use::Bound => uses.bound = true,
            Use::Submodule => uses.submodule = true,
            Use::Path => uses.path = true,
            Use::Other => uses.other = true,
        }
        Ok(())
    }

    fn visit<'tree>(
        &mut self,
        node: Node<'tree>,
        mode: Mode,
        depth: usize,
        pending: &mut Vec<(Node<'tree>, Mode, usize)>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let kind = node.kind();
        if kind == "identifier" {
            let found = match mode {
                Mode::Read => Use::Read,
                _ => Use::Other,
            };
            return self.note(node, found, check);
        }
        match kind {
            "import_statement" => {
                return self.import(node, matches!(mode, Mode::Statement { top: true }), check);
            }
            "import_from_statement" => {
                return self.import_from(
                    node,
                    matches!(mode, Mode::Statement { top: true }),
                    check,
                );
            }
            "exec_statement" => self.opaque = true,
            // In a class, Python binds `global __n` as `_Class__n`.
            "global_statement" => {
                let mut cursor = node.walk();
                for name in node.named_children(&mut cursor) {
                    let name = crate::native_evidence::lookup("python", text(self.doc, name));
                    self.opaque |=
                        name.is_ok_and(|name| name.starts_with("__") && !name.ends_with("__"));
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        if !cursor.goto_first_child() {
            return Ok(());
        }
        loop {
            let child = cursor.node();
            if child.is_named() {
                let field = cursor.field_name();
                match child_mode(node, mode, child, field) {
                    Some(mode) => pending.push((child, mode, depth + 1)),
                    None => self.note(child, Use::Bound, check)?,
                }
            }
            if !cursor.goto_next_sibling() {
                return Ok(());
            }
        }
    }

    /// `import a.b` binds `a`; `import a.b as c` binds `c`. Both load `b`.
    fn import(
        &mut self,
        node: Node<'_>,
        top: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let bound = if top { Use::Bound } else { Use::Other };
        let mut cursor = node.walk();
        for item in node.children_by_field_name("name", &mut cursor) {
            let alias = item.child_by_field_name("alias");
            let module = item.child_by_field_name("name").unwrap_or(item);
            let mut parts = module.walk();
            for (index, part) in module.named_children(&mut parts).enumerate() {
                let found = match (index, alias) {
                    (0, None) => bound,
                    (0, Some(_)) => Use::Read,
                    _ => Use::Path,
                };
                self.note(part, found, check)?;
            }
            if let Some(alias) = alias {
                self.note(alias, bound, check)?;
            }
        }
        Ok(())
    }

    fn import_from(
        &mut self,
        node: Node<'_>,
        top: bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<()> {
        let Some(module) = node.child_by_field_name("module_name") else {
            self.opaque = true;
            return Ok(());
        };
        let mut dots = 0;
        let mut last = None;
        let mut stack = vec![module];
        while let Some(part) = stack.pop() {
            match part.kind() {
                "import_prefix" => dots = text(self.doc, part).matches('.').count(),
                "identifier" => {
                    // The first part of an absolute path is a top-level module.
                    let absolute = dots == 0 && last.is_none();
                    let found = if absolute { Use::Read } else { Use::Path };
                    self.note(part, found, check)?;
                    last = Some(part);
                }
                _ => {}
            }
            let mut cursor = part.walk();
            let parts: Vec<_> = part.named_children(&mut cursor).collect();
            stack.extend(parts.into_iter().rev());
        }
        let own = dots == 1 && last.is_none();
        // `from P import n`, `from q.P import n` or `from ..P import n` in `P` itself: the
        // package's own attribute again, so it proves no binding.
        let maybe_own = last.is_some_and(|last| {
            crate::native_evidence::lookup("python", text(self.doc, last))
                .is_ok_and(|name| name == self.folder)
        });
        let bound = if top && !maybe_own {
            Use::Bound
        } else {
            Use::Other
        };
        let mut cursor = node.walk();
        for item in node.children(&mut cursor) {
            // `from .m import *` can bind any name.
            self.opaque |= item.kind() == "wildcard_import";
        }
        let mut cursor = node.walk();
        for item in node.children_by_field_name("name", &mut cursor) {
            let alias = item.child_by_field_name("alias");
            let name = item.child_by_field_name("name").unwrap_or(item);
            let renamed = alias.filter(|alias| text(self.doc, *alias) != text(self.doc, name));
            match (own, renamed) {
                (true, None) => self.note(name, Use::Submodule, check)?,
                (true, Some(alias)) => {
                    self.note(name, Use::Path, check)?;
                    self.note(alias, bound, check)?;
                }
                (false, _) => {
                    self.note(name, Use::Read, check)?;
                    self.note(alias.unwrap_or(name), bound, check)?;
                }
            }
        }
        Ok(())
    }
}

/// How `child` of `node`, in `field`, is read when `node` is read as `mode`: `None` for the
/// name a top-level definition or assignment binds.
fn child_mode(node: Node<'_>, mode: Mode, child: Node<'_>, field: Option<&str>) -> Option<Mode> {
    let kind = node.kind();
    let nested = Mode::Statement { top: false };
    Some(match mode {
        Mode::Other => Mode::Other,
        Mode::Target => match (kind, field) {
            ("attribute", Some("object")) | ("subscript", _) => Mode::Read,
            _ => Mode::Other,
        },
        Mode::Parameters => match (kind, field) {
            (_, Some("value" | "type")) => Mode::Read,
            ("parameters" | "lambda_parameters", _) => Mode::Parameters,
            _ => Mode::Other,
        },
        Mode::Read => match (kind, field) {
            ("named_expression", Some("value"))
            | ("lambda", Some("body"))
            | ("for_in_clause", Some("right")) => Mode::Read,
            ("lambda", Some("parameters")) => Mode::Parameters,
            ("for_in_clause", Some("left")) => Mode::Target,
            ("as_pattern", None) => Mode::Read,
            (
                "argument_list"
                | "attribute"
                | "await"
                | "binary_operator"
                | "boolean_operator"
                | "call"
                | "comparison_operator"
                | "concatenated_string"
                | "conditional_expression"
                | "constrained_type"
                | "decorator"
                | "dictionary"
                | "dictionary_comprehension"
                | "dictionary_splat"
                | "expression_list"
                | "format_expression"
                | "format_specifier"
                | "generator_expression"
                | "generic_type"
                | "if_clause"
                | "interpolation"
                | "keyword_argument"
                | "list"
                | "list_comprehension"
                | "list_splat"
                | "member_type"
                | "not_operator"
                | "pair"
                | "parenthesized_expression"
                | "parenthesized_list_splat"
                | "set"
                | "set_comprehension"
                | "slice"
                | "string"
                | "subscript"
                | "tuple"
                | "type"
                | "type_parameter"
                | "unary_operator"
                | "union_type"
                | "yield",
                _,
            ) => Mode::Read,
            _ => Mode::Other,
        },
        Mode::Statement { top } => match (kind, field) {
            ("module", _) => mode,
            ("block", _) => nested,
            ("expression_statement", _)
                if matches!(child.kind(), "assignment" | "augmented_assignment") =>
            {
                mode
            }
            ("expression_statement", _) => Mode::Read,
            ("assignment", Some("left")) => {
                let binds = top
                    && node
                        .child_by_field_name("right")
                        .is_some_and(|right| right.kind() != "assignment")
                    && child.kind() == "identifier";
                if binds {
                    return None;
                }
                Mode::Target
            }
            ("augmented_assignment", Some("left")) | ("for_statement", Some("left")) => {
                Mode::Target
            }
            ("assignment", Some("right" | "type"))
            | ("augmented_assignment" | "for_statement", Some("right")) => Mode::Read,
            ("function_definition" | "class_definition", Some("name")) if top => return None,
            ("function_definition", Some("parameters")) => Mode::Parameters,
            ("function_definition", Some("return_type"))
            | ("class_definition", Some("superclasses"))
            | ("type_alias_statement", Some("right"))
            | (
                "if_statement" | "elif_clause" | "while_statement" | "match_statement"
                | "case_clause",
                Some("condition" | "subject" | "guard"),
            )
            | ("with_item" | "except_clause", Some("value"))
            | ("return_statement" | "raise_statement" | "assert_statement", _) => Mode::Read,
            ("decorated_definition", Some("definition")) => mode,
            ("decorated_definition", None) => Mode::Read,
            ("delete_statement", _) => Mode::Target,
            ("with_statement" | "with_clause", _)
            | (
                "function_definition"
                | "class_definition"
                | "if_statement"
                | "elif_clause"
                | "else_clause"
                | "while_statement"
                | "for_statement"
                | "try_statement"
                | "except_clause"
                | "finally_clause"
                | "match_statement"
                | "case_clause",
                Some("body" | "consequence" | "alternative"),
            )
            | ("try_statement" | "except_clause" | "finally_clause", None) => nested,
            _ => Mode::Other,
        },
    })
}
