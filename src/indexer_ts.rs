//! TypeScript grammar choice and syntax-category policy for the native extractor.
use std::ops::Range;
use tree_sitter::{Language, Node};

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
    let Some(tree) = parser.parse(text, None) else {
        return Ok(std::iter::once(0..text.len()).collect());
    };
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
                return Ok(ranges);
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

/// Whether a JavaScript or TypeScript file exports its file-level `name` in another value, whose
/// users Trellis may not follow back to `name` (#2059): `name` is in the expression of an
/// `export default`, as in `export default wrap(name)`, or in what is assigned to `module.exports`
/// or a property of the exports. These don't count:
///
/// - a plain `export default name`, which the type checker follows;
/// - an export by the same name, as in `module.exports = { name }`: calls through it have the name;
/// - a `name` that is only called, or that is in a function or a class. What uses it there is code
///   of its own.
///
/// The parse stops when `check` fails.
pub(crate) fn exported_in_value(
    document: &crate::native_records::DocumentKey,
    text: &[u8],
    name: &str,
    check: &mut dyn FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    // `exports` has this word too. Many files have neither, and need no parse.
    if !text.windows(6).any(|word| word == b"export") {
        return Ok(false);
    }
    let grammar = if document.language == "typescript" {
        grammar(&document.path)
    } else {
        tree_sitter_javascript::LANGUAGE.into()
    };
    let Some(tree) = crate::measured_parse::parse_checked(&grammar, text, check)? else {
        return Ok(false);
    };
    let text_of = |node: Node<'_>| text.get(node.byte_range()).unwrap_or_default();
    let is_name = |node: Node<'_>| {
        matches!(node.kind(), "identifier" | "shorthand_property_identifier")
            && text_of(node) == name.as_bytes()
    };
    let has_name = |key: Option<Node<'_>>| key.is_some_and(|key| text_of(key) == name.as_bytes());
    // The exported values, each with whether the plain name is as good as an export of it.
    let mut values = Vec::new();
    let mut cursor = tree.walk();
    for statement in tree.root_node().named_children(&mut cursor) {
        match statement.kind() {
            "export_statement" => {
                values.extend(statement.child_by_field_name("value").map(|n| (n, true)));
                // TypeScript's `export = value`.
                if statement.child(1).is_some_and(|sign| sign.kind() == "=") {
                    values.extend(statement.named_child(0).map(|n| (n, false)));
                }
            }
            "expression_statement" => {
                let assignment = statement
                    .named_child(0)
                    .filter(|n| n.kind() == "assignment_expression");
                values.extend(assignment.and_then(|assignment| {
                    let left = assignment.child_by_field_name("left")?;
                    let exports = [&b"module.exports"[..], b"exports"].iter().any(|exports| {
                        let rest = text_of(left).strip_prefix(*exports);
                        rest.is_some_and(|rest| matches!(rest.first(), None | Some(b'.' | b'[')))
                    });
                    let right = assignment.child_by_field_name("right")?;
                    let same = has_name(left.child_by_field_name("property"));
                    exports.then_some((right, same))
                }));
            }
            _ => {}
        }
    }
    let mut open = Vec::new();
    for (value, plain) in values {
        if value.kind() == "object" {
            let mut parts = value.walk();
            open.extend(value.named_children(&mut parts).filter(|part| {
                let same = has_name(part.child_by_field_name("key"))
                    && part.child_by_field_name("value").is_some_and(is_name);
                !is_name(*part) && !same
            }));
        } else if !(plain && is_name(value)) {
            open.push(value);
        }
    }
    while let Some(node) = open.pop() {
        if is_name(node) {
            return Ok(true);
        }
        let called = match node.kind() {
            "arrow_function"
            | "function_expression"
            | "generator_function"
            | "method_definition"
            | "class"
            | "type_query" => continue,
            "call_expression" => node.child_by_field_name("function"),
            "new_expression" => node.child_by_field_name("constructor"),
            _ => None,
        };
        let mut parts = node.walk();
        open.extend(
            node.named_children(&mut parts)
                .filter(|part| !(is_name(*part) && Some(part.id()) == called.map(|n| n.id()))),
        );
    }
    Ok(false)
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
        exported_in_value(&document, text.as_bytes(), "f", &mut || Ok(())).unwrap()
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
        ] {
            assert!(found(path, text), "{text}");
        }
    }

    #[test]
    fn a_name_that_is_followed_or_only_used_is_not() {
        for (path, text) in [
            ("a.js", "export default f;"),
            ("a.js", "export { f as default, f as g };"),
            ("a.js", "export default { a, f };"),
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
        ] {
            assert!(!found(path, text), "{text}");
        }
    }

    /// The depth of the source is no depth of the program's stack.
    #[test]
    fn a_deep_value_needs_no_recursion() {
        let deep = 20_000;
        let (open, close) = ("wrap(".repeat(deep), ")".repeat(deep));
        found("a.js", &format!("export default {open}f{close};"));
    }
}
