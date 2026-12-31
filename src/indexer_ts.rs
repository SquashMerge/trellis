//! TypeScript grammar choice and syntax-category policy for the native extractor.
use std::ops::Range;
use tree_sitter::{Language, Node, Tree};

/// The TSX grammar for a `.tsx` path, otherwise the TypeScript grammar. The language is
/// always `typescript`; only the parser depends on the path.
pub(crate) fn grammar(path: &str) -> Language {
    if path.ends_with(".tsx") {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    } else {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
    }
}

/// A declaration file holds ambient declarations only (`.d.ts`, `.d.mts`, `.d.cts`). The
/// match is case-sensitive, like the extension match that admits the document.
pub(crate) fn declaration_only(path: &str) -> bool {
    path.ends_with(".d.ts") || path.ends_with(".d.mts") || path.ends_with(".d.cts")
}

/// The parts of a TypeScript source that only declare what other code implements: each
/// `declare …`, also `declare global { … }`, and what the parser couldn't read.
pub(crate) fn ambient_ranges(path: &str, text: &[u8]) -> anyhow::Result<Vec<Range<usize>>> {
    // Most files have none, and need no parse.
    if !text.windows(7).any(|word| word == b"declare") {
        return Ok(Vec::new());
    }
    let mut parser = crate::measured_parse::parser();
    parser.set_language(&grammar(path))?;
    Ok(match parser.parse(text, None) {
        Some(tree) => ambient_ranges_of(&tree),
        None => std::iter::once(0..text.len()).collect(),
    })
}

/// [`ambient_ranges`] of a parsed source.
fn ambient_ranges_of(tree: &Tree) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let ambient = node.is_error() || node.kind() == "ambient_declaration";
        if ambient {
            ranges.push(node.byte_range());
        }
        if !ambient && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return ranges;
            }
        }
    }
}

/// Where a method that is written `constructor` stands (#2006).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClassAround {
    /// Directly in the class at `start`, with its own name if it has one.
    Class {
        start: usize,
        name: Option<Range<usize>>,
    },
    /// In an object or an interface.
    NoClass,
}

/// [`ClassAround`] for the methods of a JavaScript or TypeScript file whose names start at
/// `names`. One whose place the parse doesn't show has no entry. The parse stops when `check`
/// fails.
pub(crate) fn classes_around(
    document: &crate::native_records::DocumentKey,
    text: &[u8],
    names: impl Iterator<Item = usize>,
    check: &mut dyn FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<std::collections::BTreeMap<usize, ClassAround>> {
    let grammar = if document.language == "typescript" {
        grammar(&document.path)
    } else {
        tree_sitter_javascript::LANGUAGE.into()
    };
    let Some(tree) = crate::measured_parse::parse_checked(&grammar, text, check)? else {
        return Ok(Default::default());
    };
    Ok(names
        .filter_map(|name| {
            let mut node = tree.root_node().descendant_for_byte_range(name, name + 1)?;
            while !matches!(
                node.kind(),
                "method_definition" | "method_signature" | "abstract_method_signature"
            ) {
                node = node.parent()?;
            }
            let own = node.child_by_field_name("name")?.start_byte() == name;
            let body = node.parent().filter(|_| own)?;
            let around = match body.kind() {
                "class_body" => {
                    let class = body.parent()?;
                    ClassAround::Class {
                        start: class.start_byte(),
                        name: class.child_by_field_name("name").map(|n| n.byte_range()),
                    }
                }
                "object" | "interface_body" | "object_type" => ClassAround::NoClass,
                _ => return None,
            };
            Some((name, around))
        })
        .collect())
}

/// The allocator calls that a [`LateTree`] may take, a few hundred kilobytes of usual code. A read
/// that has a deadline does this work beside its own.
const LATE_PARSE_CALLS: u64 = 2_000_000;

/// The syntax tree of one JavaScript or TypeScript file, parsed when it is first needed (#2059).
#[derive(Default)]
pub(crate) struct LateTree(Option<Option<Tree>>);

impl LateTree {
    /// `None` if the file is too large to parse here. The parse stops when `check` fails.
    pub(crate) fn get(
        &mut self,
        document: &crate::native_records::DocumentKey,
        text: &[u8],
        check: &mut dyn FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Option<&Tree>> {
        if self.0.is_none() {
            let grammar = if document.language == "typescript" {
                grammar(&document.path)
            } else {
                tree_sitter_javascript::LANGUAGE.into()
            };
            let limit = LATE_PARSE_CALLS;
            let tree = crate::measured_parse::parse_checked_within(&grammar, text, limit, check)?;
            self.0 = Some(tree);
        }
        Ok(self.0.as_ref().and_then(Option::as_ref))
    }

    /// [`ambient_ranges`], all of the file if it is too large.
    pub(crate) fn ambient_ranges(
        &mut self,
        document: &crate::native_records::DocumentKey,
        text: &[u8],
        check: &mut dyn FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Vec<Range<usize>>> {
        if document.language != "typescript" || !text.windows(7).any(|word| word == b"declare") {
            return Ok(Vec::new());
        }
        Ok(match self.get(document, text, check)? {
            Some(tree) => ambient_ranges_of(tree),
            None => std::iter::once(0..text.len()).collect(),
        })
    }
}

/// Whether `text` can have an [`exported_in_value`]: it has one of `export default`, `export =`
/// and `exports`.
fn may_export_in_value(text: &[u8]) -> bool {
    text.windows(6).enumerate().any(|(at, word)| {
        let rest = || text[at + 6..].trim_ascii_start();
        word == b"export"
            && [&b"default"[..], b"=", b"s", b"/"]
                .iter()
                .any(|next| rest().starts_with(next))
    })
}

/// Where [`exported_in_value`] is in the file.
#[derive(Clone, Copy, PartialEq)]
enum Exported {
    /// Not in an exported value.
    No,
    /// At one. `plain`: the name itself is as good as an export of it. `all`: this is all that the
    /// file exports, so an object's keys are the names of its exports.
    Value { plain: bool, all: bool },
    /// Inside one.
    Inside,
}

/// Whether a JavaScript or TypeScript file exports its file-level `name` in another value, whose
/// users Trellis may not follow back to `name` (#2059): `name` is in the expression of an
/// `export default`, as in `export default wrap(name)`, or in what is assigned to `module.exports`
/// or a property of the exports. It can also be declared there, as in
/// `export default wrap(function name() {})`. These don't count:
///
/// - a plain `export default name`, which the type checker follows;
/// - an export by the same name, as in `exports.name = name` or `module.exports = { name }`: calls
///   through it have the name. In `exports.run = { name }` the export is `run`;
/// - a `name` that is only called, or anything in the body of a function or a class. What uses it
///   there is code of its own.
///
/// It is also true of a file that is too large to say. The parse stops when `check` fails.
pub(crate) fn exported_in_value(
    document: &crate::native_records::DocumentKey,
    text: &[u8],
    name: &str,
    tree: &mut LateTree,
    check: &mut dyn FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    let name = name.as_bytes();
    if !may_export_in_value(text) {
        return Ok(false);
    }
    let Some(tree) = tree.get(document, text, check)? else {
        return Ok(true);
    };
    let is_name = |node: Node<'_>| {
        matches!(node.kind(), "identifier" | "shorthand_property_identifier")
            && text.get(node.byte_range()) == Some(name)
    };
    // The name, or the function or class expression that declares it.
    let is_value = |node: Node<'_>| {
        is_name(node)
            || matches!(
                node.kind(),
                "function_expression" | "generator_function" | "class"
            ) && node
                .child_by_field_name("name")
                .is_some_and(|own| text.get(own.byte_range()) == Some(name))
    };
    let mut open = vec![(tree.root_node(), Exported::No)];
    while let Some((node, at)) = open.pop() {
        if is_value(node) {
            match at {
                Exported::No | Exported::Value { plain: true, .. } => continue,
                Exported::Value { plain: false, .. } | Exported::Inside => return Ok(true),
            }
        }
        let value = matches!(at, Exported::Value { .. });
        // What is only called here isn't exported.
        let mut called = None;
        match node.kind() {
            "arrow_function"
            | "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "method_definition"
            | "class"
            | "class_declaration"
            | "abstract_class_declaration"
            | "type_query" => continue,
            "parenthesized_expression" if value => {
                open.extend(inner(node).map(|inner| (inner, at)));
                continue;
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                let right = node.child_by_field_name("right");
                let target = node.child_by_field_name("left");
                let to = target.and_then(|target| export_target(target, text));
                // The value is also that of the assignment around this one.
                let (plain, all) = match at {
                    Exported::Value { plain, all } => (plain, all),
                    _ => (true, true),
                };
                let at = match (at, to) {
                    (Exported::Inside, _) | (Exported::No, None) => at,
                    (_, to) => Exported::Value {
                        plain: plain && to == Some(ExportTarget::Property(Some(name))),
                        all: all && !matches!(to, Some(ExportTarget::Property(_))),
                    },
                };
                // An assignment can be in the target of another.
                open.extend(target.map(|target| (target, Exported::No)));
                open.extend(right.map(|right| (right, at)));
                continue;
            }
            "export_statement" => {
                let mut parts = node.walk();
                let assigned = node.children(&mut parts).any(|sign| sign.kind() == "=");
                let default = node.child_by_field_name("value");
                for part in node.named_children(&mut parts) {
                    let at = if assigned {
                        Exported::Value {
                            plain: false,
                            all: true,
                        }
                    } else if default == Some(part) {
                        // The type checker follows a name, not a function's own one.
                        let mut value = Some(part);
                        while let Some(outer) =
                            value.filter(|value| value.kind() == "parenthesized_expression")
                        {
                            value = inner(outer);
                        }
                        Exported::Value {
                            plain: value.is_some_and(is_name),
                            all: false,
                        }
                    } else {
                        Exported::No
                    };
                    open.push((part, at));
                }
                continue;
            }
            "object" if matches!(at, Exported::Value { all: true, .. }) => {
                let mut parts = node.walk();
                open.extend(
                    node.named_children(&mut parts)
                        .filter(|part| {
                            let key = part.child_by_field_name("key");
                            let same = key.and_then(|key| key_name(key, text)) == Some(name)
                                && part.child_by_field_name("value").is_some_and(is_value);
                            !is_name(*part) && !same
                        })
                        .map(|part| (part, Exported::Inside)),
                );
                continue;
            }
            "call_expression" => called = node.child_by_field_name("function"),
            "new_expression" => called = node.child_by_field_name("constructor"),
            _ => {}
        }
        let at = if value { Exported::Inside } else { at };
        let mut parts = node.walk();
        open.extend(
            node.named_children(&mut parts)
                .filter(|part| !(Some(*part) == called && unwrapped(*part).is_some_and(is_value)))
                .map(|part| (part, at)),
        );
    }
    Ok(false)
}

/// The first part of `node` that is no comment.
fn inner(node: Node<'_>) -> Option<Node<'_>> {
    let mut parts = node.walk();
    node.named_children(&mut parts)
        .find(|part| part.kind() != "comment")
}

/// The name that a property's key says: a name or a plain string.
fn key_name<'a>(key: Node<'_>, text: &'a [u8]) -> Option<&'a [u8]> {
    match key.kind() {
        "property_identifier" => text.get(key.byte_range()),
        "string" if key.named_child_count() == 1 => text.get(key.named_child(0)?.byte_range()),
        _ => None,
    }
}

/// What an assignment exports.
#[derive(Clone, Copy, PartialEq)]
enum ExportTarget<'a> {
    /// `exports` or `module.exports`.
    All,
    /// A property of them, or one further in. With its name if it is an export's own and the text
    /// says it.
    Property(Option<&'a [u8]>),
}

/// What an assignment to `target` exports, if anything.
fn export_target<'a>(target: Node<'_>, text: &'a [u8]) -> Option<ExportTarget<'a>> {
    let is = |node: Node<'_>, name: &[u8]| {
        node.kind() == "identifier" && text.get(node.byte_range()) == Some(name)
    };
    let mut node = unwrapped(target)?;
    let mut last = None;
    while !is(node, b"exports") {
        let property = match node.kind() {
            "member_expression" => node.child_by_field_name("property"),
            "subscript_expression" => node.child_by_field_name("index"),
            _ => return None,
        };
        let key = property.and_then(|key| key_name(key, text));
        node = unwrapped(node.child_by_field_name("object")?)?;
        if key == Some(b"exports") && is(node, b"module") {
            break;
        }
        // In `exports.a.name` the export is `a`, and `name` is only a property in it.
        last = Some(if last.is_none() { key } else { None });
    }
    Some(last.map_or(ExportTarget::All, ExportTarget::Property))
}

/// `node` without parentheses and TypeScript's `as`, `satisfies` and `!`.
fn unwrapped(mut node: Node<'_>) -> Option<Node<'_>> {
    while matches!(
        node.kind(),
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
    ) {
        node = inner(node)?;
    }
    Some(node)
}

/// The body of a function, method, arrow or generator, or a class static block. A
/// declaration-only document measures nothing inside one, and the skip is not a gap.
pub(crate) fn is_executable_body(n: Node<'_>) -> bool {
    match n.kind() {
        "class_static_block" => true,
        "statement_block" => n.parent().is_some_and(|parent| {
            matches!(
                parent.kind(),
                "function_declaration"
                    | "function_expression"
                    | "generator_function_declaration"
                    | "generator_function"
                    | "method_definition"
                    | "arrow_function"
            )
        }),
        _ => false,
    }
}

/// The declaration kind of a TypeScript-only node, or else of a shared JavaScript one, in
/// the document `text`. A parameter declares a field only as a parameter property, in a
/// constructor.
pub(crate) fn native_ts_kind(n: Node<'_>, text: &str) -> Option<&'static str> {
    Some(match n.kind() {
        "abstract_class_declaration" | "interface_declaration" | "enum_declaration" => "type",
        "type_alias_declaration" => "alias",
        "internal_module" | "module" => "namespace",
        "function_signature" => "function",
        "method_signature" | "abstract_method_signature" => "method",
        "public_field_definition" | "property_signature" => "field",
        "required_parameter" | "optional_parameter" if is_parameter_property(n, text) => "field",
        _ => return crate::indexer::native_js_kind(n),
    })
}

/// A constructor parameter with an accessibility, `override` or `readonly` modifier.
fn is_parameter_property(n: Node<'_>, text: &str) -> bool {
    let mut cursor = n.walk();
    let modified = n.children(&mut cursor).any(|child| {
        matches!(
            child.kind(),
            "accessibility_modifier" | "override_modifier" | "readonly"
        )
    });
    modified
        && n.parent()
            .and_then(|list| list.parent())
            .filter(|method| method.kind() == "method_definition")
            .and_then(|method| method.child_by_field_name("name"))
            .is_some_and(|name| {
                name.kind() == "property_identifier"
                    && text.get(name.byte_range()) == Some("constructor")
            })
}

/// The node that names a TypeScript parameter or namespace, when the kind has its own rule:
/// `Some(None)` is decided as nameless. A parameter is named by an identifier `pattern`. A
/// namespace by its identifier, the rightmost segment of a dotted name, or the text of a
/// string; `declare global` is no namespace node and so declares nothing.
pub(crate) fn name_node(n: Node<'_>) -> Option<Option<Node<'_>>> {
    match n.kind() {
        "required_parameter" | "optional_parameter" => Some(
            n.child_by_field_name("pattern")
                .filter(|pattern| pattern.kind() == "identifier"),
        ),
        "internal_module" | "module" => {
            Some(
                n.child_by_field_name("name")
                    .and_then(|name| match name.kind() {
                        "identifier" => Some(name),
                        "nested_identifier" => name.child_by_field_name("property"),
                        "string" => {
                            let mut cursor = name.walk();
                            name.named_children(&mut cursor)
                                .find(|child| child.kind() == "string_fragment")
                        }
                        _ => None,
                    }),
            )
        }
        _ => None,
    }
}

/// A type annotation (`: T`, `: x is T`, `: asserts x`) measures as the type it wraps.
pub(crate) fn unwrap_annotation(n: Node<'_>) -> Node<'_> {
    if matches!(
        n.kind(),
        "type_annotation" | "type_predicate_annotation" | "asserts_annotation"
    ) {
        n.named_child(0).unwrap_or(n)
    } else {
        n
    }
}

/// A call written in type syntax, such as `typeof import("m")` or `import("m").T`. Types
/// are erased, so it is no invocation. Type syntax never encloses runtime code, so the walk
/// stops at the first statement, block or class body.
pub(crate) fn in_type_context(n: Node<'_>) -> bool {
    let mut child = n;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "type_annotation"
            | "type_predicate_annotation"
            | "asserts_annotation"
            | "opting_type_annotation"
            | "omitting_type_annotation"
            | "adding_type_annotation"
            | "type_alias_declaration"
            | "type_arguments"
            | "type_parameters"
            | "type_query"
            | "interface_declaration"
            | "implements_clause"
            | "extends_type_clause" => return true,
            // `x as T` and `x satisfies T`: the type follows the expression.
            "as_expression" | "satisfies_expression" => {
                return parent
                    .named_child(0)
                    .is_some_and(|value| value.id() != child.id());
            }
            "program" | "statement_block" | "class_body" => return false,
            kind if kind.ends_with("_statement") => return false,
            _ => child = parent,
        }
    }
    false
}

#[cfg(test)]
mod ambient_tests {
    #[test]
    fn declarations_and_unreadable_parts_are_ambient() {
        let text = "declare const a: string;\nfunction cut(){ const b = @@; }\n";
        let ranges = super::ambient_ranges("cut.ts", text.as_bytes()).unwrap();
        let body = text.find('{').unwrap()..text.rfind('}').unwrap();
        let [declared, unreadable @ ..] = &ranges[..] else {
            panic!("no range");
        };
        assert_eq!(declared.start, 0);
        assert!(!unreadable.is_empty());
        for range in unreadable {
            assert!(
                body.start < range.start && range.end <= body.end,
                "{ranges:?}"
            );
        }
    }
}

#[cfg(test)]
mod class_tests {
    use super::{ClassAround, classes_around};

    /// Each constructor's own class, whatever is around it.
    #[test]
    fn a_constructor_belongs_to_the_class_it_is_written_in() {
        for (path, text, expected) in [
            ("a.js", "class A { constructor() {} }", Some(Some("A"))),
            ("a.js", "const A = class { constructor() {} };", Some(None)),
            (
                "a.js",
                "const A = class B { constructor() {} };",
                Some(Some("B")),
            ),
            (
                "a.js",
                "class X extends mix(class { constructor() {} }) {}",
                Some(None),
            ),
            ("a.js", "const o = { constructor() {} };", None),
            (
                "a.ts",
                "abstract class A<T> { constructor(x: T); }",
                Some(Some("A")),
            ),
            ("a.ts", "interface I { constructor(): void; }", None),
            (
                "a.tsx",
                "export default class { constructor() {} }",
                Some(None),
            ),
        ] {
            let document = crate::native_records::DocumentKey {
                source_set_id: String::new(),
                language: if path == "a.js" {
                    "javascript"
                } else {
                    "typescript"
                }
                .into(),
                path: path.into(),
            };
            let at = text.find("constructor").unwrap();
            let found =
                classes_around(&document, text.as_bytes(), [at].into_iter(), &mut || Ok(()))
                    .unwrap();
            let found = match &found[&at] {
                ClassAround::Class { name, .. } => Some(name.clone().map(|name| &text[name])),
                ClassAround::NoClass => None,
            };
            assert_eq!(found, expected, "{text}");
        }
    }
}

#[cfg(test)]
mod exported_tests {
    use super::exported_in_value;

    fn found(path: &str, text: &str) -> bool {
        found_in(path, &format!("const f = () => 1;\n{text}"))
    }

    fn found_in(path: &str, text: &str) -> bool {
        let document = crate::native_records::DocumentKey {
            source_set_id: String::new(),
            language: if path == "a.js" {
                "javascript"
            } else {
                "typescript"
            }
            .into(),
            path: path.into(),
        };
        let mut tree = super::LateTree::default();
        exported_in_value(&document, text.as_bytes(), "f", &mut tree, &mut || Ok(())).unwrap()
    }

    #[test]
    fn a_value_made_with_the_name_is_exported() {
        for (path, text) in [
            ("a.js", "export default wrap(f);"),
            ("a.js", "export default connect(a)(wrap((f), 1));"),
            ("a.js", "export default new Wrapper(f);"),
            ("a.js", "export default { run: f };"),
            ("a.js", "export default wrap({ f });"),
            ("a.js", "export default f.bind(a);"),
            ("a.tsx", "export default f as Handler;"),
            ("a.tsx", "export default <f />;"),
            ("a.ts", "export = wrap(f);"),
            ("a.ts", "export = f;"),
            ("a.js", "module.exports = f;"),
            ("a.js", "module.exports = { a, run: f };"),
            ("a.js", "module.exports.run = f;"),
            ("a.js", "module.exports['run'] = wrap(f);"),
            ("a.js", "exports.run = f;"),
            ("a.js", "exports = module.exports = wrap(f);"),
            ("a.js", "exports.f = module.exports = f;"),
            ("a.js", "var api = module.exports = { run: f };"),
            ("a.js", "const api = (module.exports = wrap(f));"),
            ("a.js", "(module.exports = wrap(f));"),
            ("a.js", "if (a) { module.exports = wrap(f); }"),
            ("a.js", "exports.a = f, exports.b = a;"),
            ("a.js", "module['exports'] = wrap(f);"),
            ("a.js", "module\n  .exports /* a */ .run = f;"),
            ("a.js", "exports[a] = f;"),
            ("a.js", "export /* a */ default wrap(f);"),
            ("a.js", "export default /* a */ wrap(f);"),
            ("a.js", "module.exports = /* a */ wrap(f);"),
            ("a.ts", "export /* a */ = wrap(f);"),
            ("a.ts", "export = // a\n  wrap(f);"),
            ("a.js", "(module.exports = f).default = f;"),
            ("a.js", "(module.exports = wrap(f)).displayName = 'f';"),
            ("a.ts", "(module as any).exports = wrap(f);"),
        ] {
            assert!(found(path, text), "{text}");
        }
    }

    #[test]
    fn a_name_that_is_followed_or_only_used_is_not() {
        for (path, text) in [
            ("a.js", "export default f;"),
            ("a.js", "export { f as default, f as g };"),
            ("a.js", "module.exports = { f: f, run: a };"),
            ("a.js", "exports.f = f;"),
            ("a.js", "export const g = wrap(f);"),
            ("a.js", "export default f(a);"),
            ("a.js", "export default new f(a);"),
            ("a.js", "export default wrap(() => f(1));"),
            ("a.js", "export default { run() { return f(1); } };"),
            ("a.js", "export default function g() { return wrap(f); }"),
            ("a.js", "export default class { run = f; }"),
            ("a.js", "export default wrap(a.f, { f: 1 });"),
            ("a.ts", "export default wrap(a as typeof f);"),
            ("a.js", "wrap(f); // exports"),
            ("a.js", "other.exports = f;"),
            ("a.js", "exportsOf = wrap(f);"),
            ("a.js", "exports = module.exports = { f };"),
            ("a.js", "module.exports = ({ f });"),
            ("a.js", "module.exports = { 'f': f };"),
            ("a.js", "exports['f'] = f;"),
            ("a.js", "exports.f = module.exports.f = f;"),
            ("a.js", "export default (f);"),
            ("a.js", "export default (/* a */ f);"),
            ("a.js", "exports.g = function g() { return f; };"),
            ("a.js", "export default wrap(function g(f) { return f; });"),
            ("a.js", "export default lazy(() => f);"),
        ] {
            assert!(!found(path, text), "{text}");
        }
    }

    /// Only a key of all the exports is the name of one: `exports.run = { f }` exports `run`.
    #[test]
    fn a_name_in_the_object_of_another_export_is_exported() {
        for (text, exported) in [
            ("exports.run = { f };", true),
            ("exports.run = { f: f };", true),
            ("exports.run = ({ f });", true),
            ("exports['run'] = { f };", true),
            ("exports[a] = { f };", true),
            ("exports.f = { f };", true),
            ("exports.default = { f };", true),
            ("module.exports.run = { f };", true),
            ("module.exports = { run: { f } };", true),
            ("module.exports = { f: { f } };", true),
            ("exports.run = module.exports = { f };", true),
            ("module.exports = exports.run = { f };", true),
            ("export default { f };", true),
            ("export default { f: f };", true),
            ("module.exports = { f };", false),
            ("module.exports = { f: f };", false),
            ("exports = module.exports = { f };", false),
            ("module.exports = exports = { f };", false),
            ("exports.run = { f: 1, a };", false),
            // The value goes on through another name.
            ("export const run = { f };", false),
        ] {
            for path in ["a.js", "a.ts"] {
                assert_eq!(found(path, text), exported, "{path}: {text}");
            }
        }
        assert!(found("a.ts", "export = { run: { f } };"));
        assert!(!found("a.ts", "export = { f };"));
    }

    /// Only the first property after `exports` is the name of an export.
    #[test]
    fn a_name_of_a_property_in_another_export_is_exported() {
        for (text, exported) in [
            ("exports.a.f = f;", true),
            ("module.exports.a.f = f;", true),
            ("exports.a.b.f = f;", true),
            ("exports['a']['f'] = f;", true),
            ("exports[a].f = f;", true),
            ("exports.default.f = f;", true),
            ("exports.f.f = f;", true),
            ("exports.f = exports.a.f = f;", true),
            ("exports.a.f = exports.f = f;", true),
            ("exports.f = f;", false),
            ("module.exports.f = f;", false),
            ("module['exports'].f = f;", false),
            ("exports.a.f = a;", false),
        ] {
            for path in ["a.js", "a.ts"] {
                assert_eq!(found(path, text), exported, "{path}: {text}");
            }
        }
    }

    /// Parentheses and TypeScript's marks don't make a callee more than one.
    #[test]
    fn a_callee_in_parentheses_is_only_called() {
        let both = ["a.js", "a.ts"];
        let ts = ["a.ts"];
        for (paths, text, exported) in [
            (&both[..], "export default (f)(a);", false),
            (&both, "export default ((f))(a);", false),
            (&both, "export default (/* a */ f)(a);", false),
            (&both, "export default new (f)(a);", false),
            (&both, "export default new (f)();", false),
            (&both, "module.exports = (f)(a);", false),
            (&both, "module.exports = { run: (f)(a) };", false),
            (&both, "export default (f)(a)(a);", false),
            (&both, "module.exports = (function f() {})();", false),
            (&ts, "export default (f as any)(a);", false),
            (&ts, "export default f!(a);", false),
            (&ts, "export default (f!)(a);", false),
            (&ts, "export default (f satisfies A)(a);", false),
            (&ts, "export default new (f as any)(a);", false),
            (&both, "export default (f)(f);", true),
            (&both, "export default ((f))((f));", true),
            (&both, "export default new (f)(f);", true),
            (&both, "export default (wrap(f))(a);", true),
            (&both, "export default (a, f)(a);", true),
            (&both, "export default (f).bind(a);", true),
            (&ts, "export default (f as any)(f);", true),
            (&ts, "export default f!(f);", true),
            (&ts, "export default (f satisfies A)(f);", true),
        ] {
            for path in paths {
                assert_eq!(found(path, text), exported, "{path}: {text}");
            }
        }
    }

    /// A function or class can be declared in the exported value itself.
    #[test]
    fn a_declaration_in_the_exported_value_is_exported() {
        for (path, text, exported) in [
            ("a.js", "export default memo(function f() {});", true),
            (
                "a.tsx",
                "export default memo(function f() { return null; });",
                true,
            ),
            ("a.js", "export default (function f() {});", true),
            ("a.js", "export default wrap(class f {});", true),
            ("a.ts", "export default wrap(class f {});", true),
            ("a.js", "module.exports = function f(a) {};", true),
            ("a.js", "module.exports = function* f(a) {};", true),
            ("a.js", "exports.run = async function f(a) {};", true),
            ("a.js", "module.exports = { run: function f(a) {} };", true),
            ("a.js", "module.exports = class f {};", true),
            ("a.js", "export default function f() {}", false),
            ("a.js", "export default function* f() {}", false),
            ("a.js", "export default class f {}", false),
            ("a.ts", "export default abstract class f {}", false),
            ("a.js", "exports.f = function f() {};", false),
            ("a.js", "module.exports = { f: function f() {} };", false),
            ("a.js", "module.exports = { f() {} };", false),
            ("a.js", "exports.g = wrap(() => function f() {});", false),
            ("a.js", "const g = function f() {}; exports.h = 1;", false),
        ] {
            assert_eq!(found_in(path, text), exported, "{path}: {text}");
        }
    }

    /// The depth of the source is no depth of the program's stack.
    #[test]
    fn a_deep_value_needs_no_recursion() {
        let deep = 20_000;
        let (open, close) = ("wrap(".repeat(deep), ")".repeat(deep));
        found("a.js", &format!("export default {open}f{close};"));
    }

    /// Only a file that may have such an export is parsed, and one that is too large for that has
    /// it as far as anyone can tell.
    #[test]
    fn a_large_file_is_not_parsed_to_its_end() {
        let large = "a(1, [2, 3], { b: 4 });\n".repeat(200_000);
        assert!(found("a.js", &format!("{large}export default f;")));
        assert!(!found("a.js", &format!("{large}export const g = f;")));
    }
}
