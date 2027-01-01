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
        called_at: None,
        module_at: None,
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
        // Wherever the attribute is written: a list macro's tokens and a definition's body.
        r#"proptest! { #[serde(default = "target")] struct R; }"#,
        r#"macro_rules! m { () => { #[serde(default = "target")] struct R; }; }"#,
        r#"#[unsafe(export_name = "target")]"#,
        r#"#[cfg_attr(feature = "x", unsafe(helper("target")))]"#,
        // A `cfg_attr` at any depth applies its attributes.
        &format!(
            r#"#[{}serde(default = "target"){}]"#,
            r#"cfg_attr(feature = "other", "#.repeat(500),
            ")".repeat(500)
        ),
        // Names a program can bind to its own macro or derive helper: each compiled with rustc
        // 1.99.1, calling `target` from the string.
        r#"use attrs::callback as test; #[test("target")] fn f() {}"#,
        r#"#[derive(attrs::Probe)] #[test = "target"] struct S;"#,
        r#"#[rustfmt::callback("target")] fn f() {}"#,
        r#"#[clippy::callback("target")] fn f() {}"#,
        r#"use attrs::callback as derive; #[derive("target")] fn f() {}"#,
        r#"use attrs::callback as global_allocator; #[global_allocator("target")] fn f() {}"#,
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
        &format!(
            r#"#[{}inline{}]"#,
            r#"cfg_attr(feature = "target", "#.repeat(500),
            ")".repeat(500)
        ),
        r#"#[cfg_attr(a, cfg_attr(feature = "target", inline), doc = "target")]"#,
        r#"#[should_panic(expected = "target")]"#,
        r#"#[serde(rename = "targets", default = "my_target")]"#,
        // Not an attribute.
        r#"json!(["target"])"#,
        r##"format!("#[serde(default = \"target\")]")"##,
    ] {
        assert!(!spells(text, "target"), "{text}");
    }
}

/// A name a program can bind to its own macro is read as a helper's; the real one beside it,
/// and a built-in no program can rebind, add nothing.
#[test]
fn a_rebindable_name_is_no_proof_of_a_built_in() {
    for (shadowed, real) in [
        (
            r#"use attrs::callback as test; #[test("target")] fn f() {}"#,
            "#[test] #[ignore = \"target\"] fn f() {}",
        ),
        (
            r#"#[derive(attrs::Probe)] #[test = "target"] struct S;"#,
            r#"#[derive(Debug)] #[must_use = "target"] struct S;"#,
        ),
        (
            r#"extern crate rustfmt; #[rustfmt::callback("target")] fn f() {}"#,
            r#"#[rustfmt::skip] #[doc = "target"] fn f() {}"#,
        ),
        (
            r#"mod clippy { pub use attrs::callback; } #[clippy::callback("target")] fn f() {}"#,
            r#"#[allow(clippy::all, reason = "target")] fn f() {}"#,
        ),
    ] {
        assert!(spells(shadowed, "target"), "{shadowed}");
        assert!(!spells(real, "target"), "{real}");
    }
}

/// Flat input: every string comes back once, in text order, across `cfg_attr` siblings, and
/// a probe's work grows with the names, not faster.
#[test]
fn flat_attributes_are_read_in_order_and_linear_work() {
    let one = r#"#[cfg_attr(feature = "p", helper("a"), doc = "d", helper("b"))] "#;
    let mut previous = None;
    for count in [500, 1_000, 2_000] {
        let text = one.repeat(count);
        let expected: Vec<usize> = (0..count)
            .flat_map(|n| {
                [r#""a""#, r#""b""#].map(|string| n * one.len() + one.find(string).unwrap())
            })
            .collect();
        assert_eq!(attributes::helper_strings(text.as_bytes()), expected);
        let mut steps = 0;
        assert!(
            opaque(&text)
                .classify_counted("absent", &mut steps)
                .is_none()
        );
        assert_eq!(steps, 2 * count);
        if let Some(previous) = previous.replace(steps) {
            assert_eq!(steps, 2 * previous);
        }
    }
}

/// A string holds the identifiers of its value: not its prefix or escapes, and not what an
/// unrelated character might spell. An included text answers the same.
#[test]
fn a_helper_attribute_string_is_read_by_its_value() {
    let check = || Ok(());
    let scope = IncludeScope::new("r", &check, None);
    for (string, name, expected) in [
        (r##"r#"other"#"##, "r", false),
        (r#"b"other""#, "b", false),
        (r##"br#"other"#"##, "br", false),
        (r#"c"other""#, "c", false),
        (r#""other\n""#, "n", false),
        (r#""\x74arget""#, "x74arget", false),
        (r#""a\target""#, "target", false),
        ("\"α\"", "β", false),
        ("\"é\"", "target", false),
        (r#""Kite""#, "Kelp", false),
        ("\"targeté\"", "target", false),
        (r#""r#target""#, "r", false),
        (r#""target2 my_target""#, "target", false),
        (r#""r#target""#, "target", true),
        (r#""\u{74}arget""#, "target", true),
        (r#"b"\xfftarget\xff""#, "target", true),
        ("\"\\\r\n  target\"", "target", true),
        // An escape Rust does not accept: the text as written.
        (r#""\q target""#, "target", true),
        (r#""\xZZ target \u{110000}""#, "target", true),
        (r#"c"\xfftarget""#, "target", true),
        (r#"b"\u{74}arget""#, "target", false),
        (r#""\u{00000074}arget""#, "target", false),
        (r#""\xFFtarget""#, "target", false),
        (r#""\xFFtarget""#, "xFFtarget", true),
        ("\"\\q α\"", "α", true),
        ("\"\\q α\"", "β", false),
        // A continuation keeps the form feed after it.
        ("\"tar\\\n\u{c}get\"", "get", true),
        ("\"tar\\\n\u{c}get\"", "target", false),
        ("\"tar\\\n \tget\"", "target", true),
        // A `{…}` in a helper's string is text like the rest.
        ("\"{α}\"", "α", true),
        ("\"{α}\"", "β", false),
        ("\"{targeté}\"", "target", false),
        ("\"{target}\"", "target", true),
        // NFC: a combining accent, and the Kelvin sign.
        ("\"cafe\u{301}\"", "caf\u{e9}", true),
        ("\"\u{212A}elp\"", "Kelp", true),
        ("\"m::α\"", "α", true),
    ] {
        let text = format!("#[helper({string})]");
        assert_eq!(spells(&text, name), expected, "{text} {name}");
        let included = Include::Text(Arc::new(Spelled::of(&opaque(&text), &scope).unwrap()), true);
        for probe in [Probe::Name(name), Probe::Reference(name)] {
            assert_eq!(included.could_hold(probe), expected, "{text} {name}");
        }
    }
    // An unproved macro's tokens keep #1738's rule: any string holds any name.
    assert!(
        opaque(r#"relay!(#[helper("α")])"#)
            .first(Probe::Name("β"))
            .is_some()
    );
}

/// rustc's answer for every escape, each character after a backslash, and each whitespace
/// character after a line continuation, in each kind of literal.
#[test]
fn escapes_decode_as_rustc_decodes_them() {
    let bytes = |hex: &str| -> Vec<u8> {
        (0..hex.len() / 2)
            .map(|n| u8::from_str_radix(&hex[2 * n..2 * n + 2], 16).unwrap())
            .collect()
    };
    let (mut accepted, mut rejected) = (0, 0);
    for row in include_str!("rust_escapes.txt").lines() {
        if row.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = row.split(' ').collect();
        let body = bytes(fields[0]);
        for (kind, value) in (*b"\"bc").into_iter().zip(&fields[1..]) {
            let decoded = attributes::decode(&body, kind);
            let expected = (*value != "-").then(|| bytes(value));
            *(if expected.is_some() {
                &mut accepted
            } else {
                &mut rejected
            }) += 1;
            let shown = (char::from(kind), String::from_utf8_lossy(&body));
            assert_eq!(
                decoded.as_ref().map(|(value, _)| value),
                expected.as_ref(),
                "{shown:?}"
            );
            // Each byte of a value comes from the literal's own text, in order.
            let sources = decoded.map_or(Vec::new(), |(_, sources)| sources);
            assert!(sources.is_sorted() && sources.iter().all(|&at| at < body.len()));
        }
    }
    assert_eq!((accepted, rejected), (310, 536));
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
    assert!(spelled.named.contains("target") && !spelled.literal && !spelled.unknown);
}

/// A string at each of many nesting levels is judged by the kinds of group around it, which
/// the scan keeps as a set.
#[test]
fn a_string_at_every_nesting_level_is_read_once() {
    let level = r#"cfg_attr("p", "#;
    let count = 2 * 1024 * 1024 / level.len();
    let text = format!("#[{}helper(\"target\")", level.repeat(count));
    assert!(spells(&text, "target"));
    assert!(!spells(&text, "p"));
}

/// Hostile nesting and unclosed groups never panic, and strings come back in order.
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
        assert!(attributes::helper_strings(text.as_bytes()).is_sorted());
    }
}
