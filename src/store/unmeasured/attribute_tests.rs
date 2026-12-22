//! #1813: a helper attribute's string literal holds the names it spells, and no other.
use super::*;

fn opaque(text: &str) -> DocumentRegions {
    DocumentRegions {
        vid: 0,
        unread: false,
        path: "src/a.rs".into(),
        language: "rust".into(),
        rust_opaque: true,
        regions: rust_regions(
            vec![(0, text.as_bytes().to_vec())],
            "src/a.rs",
            &Identity::of(text.as_bytes()),
        ),
        any_at: None,
        whole: None,
        searched: true,
    }
}

/// Both probes and the classifier agree on whether `text` could hold `name`, by a `literal`.
fn spells(text: &str, name: &str) -> bool {
    let document = opaque(text);
    let call = document.first(Probe::Name(name));
    let class = document.classify(name);
    assert_eq!(call.is_some(), class.is_some(), "{text}");
    assert_eq!(
        call.is_some(),
        document.first(Probe::Reference(name)).is_some(),
        "{text}"
    );
    if let Some(class) = class {
        assert_eq!(
            (class.cause, Some(class.at)),
            (Cause::Literal, call),
            "{text}"
        );
    }
    call.is_some()
}

#[test]
fn a_helper_attribute_string_holds_only_the_names_it_spells() {
    for text in [
        r#"#[serde(deserialize_with = "target")]"#,
        r#"#[serde(with = "codec::target")]"#,
        r#"#[serde(default = "Self::target")]"#,
        r#"#[serde(remote = "target")]"#,
        r##"#[serde(from = r#"Vec<target>"#)]"##,
        r#"#[serde(try_from = "t\x61rget")]"#,
        r#"#![helper = "target"]"#,
        r#"#[serde::helper("target")]"#,
        r#"#[ /* c */ serde(into = /* c */ "target")]"#,
        r#"#[builder(default = "target()")]"#,
        r#"#[cfg_attr(feature = "x", inline, serde(default = "target"))]"#,
        r#"#[cfg_attr(all(a, b), cfg_attr(feature = "y", serde(default = "target")))]"#,
        r#"#[unsafe(helper("target"))]"#,
        // Wherever the attribute is written: a list macro's tokens and a definition's body.
        r#"proptest! { #[serde(default = "target")] struct R; }"#,
        r#"macro_rules! m { () => { #[serde(default = "target")] struct R; }; }"#,
        // Too deep to read by parts: judged as a helper attribute.
        &format!(
            r#"#[{}cfg(feature = "target"){}]"#,
            "cfg_attr(a, ".repeat(9),
            ")".repeat(9)
        ),
    ] {
        assert!(spells(text, "target"), "{text}");
        assert!(!spells(text, "unrelated"), "{text}");
    }
    for text in [
        r#"#[doc = "target"]"#,
        r#"#![doc = "target"]"#,
        r#"#[cfg(feature = "target")]"#,
        r#"#[cfg_attr(feature = "target", serde(default))]"#,
        r#"#[cfg_attr(feature = "target", doc = "target")]"#,
        r#"#[deprecated(note = "target")]"#,
        r#"#[expect(unused, reason = "target")]"#,
        r#"#[clippy::msrv = "target"]"#,
        r#"#[should_panic(expected = "target")]"#,
        r#"#[serde(rename = "targets", default = "my_target")]"#,
        // Not an attribute.
        r#"json!(["target"])"#,
        r##"format!("#[serde(default = \"target\")]")"##,
    ] {
        assert!(!spells(text, "target"), "{text}");
    }
}

/// An attribute adds no call to the declaration it is written in, and its string with a `(`
/// is no measured call shape.
#[test]
fn a_helper_attribute_string_is_no_outgoing_gap() {
    let text = r#"#[builder(default = "target()")]"#;
    let without = r#"#[builder(default = "")]"#;
    let outgoing = |text: &str| opaque(text).first(Probe::CallWithin(0, usize::MAX));
    assert_eq!(outgoing(text), outgoing(without));
}

/// A code spelling still names the document's cause, and an included text's helper strings
/// count for its includer, decoded too.
#[test]
fn attribute_strings_join_the_other_causes() {
    let document = opaque(r#"#[helper("target", target)]"#);
    assert_eq!(document.classify("target").unwrap().cause, Cause::Name);
    let check = || Ok(());
    let scope = IncludeScope::new("r", &check, None);
    let included = opaque(r#"#[serde(default = "t\x61rget", rename = "id")]"#);
    let spelled = Spelled::of(&included, &scope).unwrap();
    assert!(spelled.calls.could_spell("target") && spelled.references.could_spell("target"));
    assert!(!spelled.calls.could_spell("unrelated") && !spelled.literal && !spelled.unknown);
}

/// Hostile nesting and unclosed groups are read in bounded work, and never panic.
#[test]
fn malformed_attributes_are_bounded() {
    for text in [
        "#[".repeat(20_000),
        format!("#[{}\"target\"", "cfg_attr(a, ".repeat(20_000)),
        "#[serde(\"target\"".into(),
        "#[)\"target\"]".into(),
        "#[cfg_attr(\"target\"".into(),
        "#[] #![] #[::] #[cfg_attr()] \"\"".into(),
    ] {
        attributes::helper_strings(text.as_bytes());
    }
}
