//! Java syntax-category policy for the validated native-only extractor.
use tree_sitter::Node;

/// Closed #22 syntax categories measured by the Java adapter, not semantic types.
pub(crate) fn native_kind(n: Node<'_>) -> Option<&'static str> {
    Some(match n.kind() {
        "class_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "record_declaration"
        | "annotation_type_declaration" => "type",
        "method_declaration" | "annotation_type_element_declaration" => "method",
        "constructor_declaration" | "compact_constructor_declaration" => "constructor",
        "lambda_expression" => "anonymousFunction",
        "variable_declarator" if n.parent().is_some_and(|p| p.kind() == "spread_parameter") => {
            return None;
        }
        "variable_declarator" if n.parent().is_some_and(|p| p.kind() == "field_declaration") => {
            "field"
        }
        "variable_declarator" => "variable",
        "formal_parameter" | "spread_parameter" => "parameter",
        _ => return None,
    })
}

/// Whether `new` can create an object of the type whose name starts at `name`: a class, a record
/// or an interface (`new X() { … }`), but no enum or annotation type (#2006). A type that the
/// parse doesn't show counts as one. The parse stops when `check` fails.
pub(crate) fn created_with_new(
    text: &[u8],
    name: Option<usize>,
    check: &mut dyn FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    let grammar = tree_sitter_java::LANGUAGE.into();
    let tree = crate::measured_parse::parse_checked(&grammar, text, check)?;
    let kind = tree.as_ref().zip(name).and_then(|(tree, name)| {
        let named = tree.root_node().descendant_for_byte_range(name, name + 1)?;
        let owner = named.parent()?;
        (owner.child_by_field_name("name") == Some(named)).then(|| owner.kind())
    });
    Ok(!matches!(
        kind,
        Some("enum_declaration" | "annotation_type_declaration")
    ))
}

#[cfg(test)]
mod created_with_new_tests {
    #[test]
    fn enums_and_annotation_types_are_never_created_with_new() {
        for (text, expected) in [
            ("class X {}", true),
            ("abstract class X {}", true),
            ("interface X {}", true),
            ("record X(int a) {}", true),
            ("enum X { A }", false),
            ("@interface X {}", false),
        ] {
            let name = text.find('X');
            let found = super::created_with_new(text.as_bytes(), name, &mut || Ok(())).unwrap();
            assert_eq!(found, expected, "{text}");
        }
        assert!(super::created_with_new(b"enum X { A }", None, &mut || Ok(())).unwrap());
    }
}
