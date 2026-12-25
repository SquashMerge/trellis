#![cfg(feature = "test-support")]
//! #1813: a helper attribute's string literal that spells a function's name keeps its caller
//! answers from `complete`, and is named as a candidate. Each case has its own target and its own document.
use crate::explore_catalog::{Checkout, section};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

/// `(target, the document that may spell it)`; `NAME` stands for the target.
type Case = (&'static str, String);

fn field(attribute: &str) -> String {
    format!("pub struct Row {{\n    {attribute}\n    pub id: u8,\n}}\n")
}

fn named(cases: Vec<Case>) -> Vec<Case> {
    cases
        .into_iter()
        .map(|(name, text)| (name, text.replace("NAME", name)))
        .collect()
}

/// A string of each of these spells the target, which is declared as a function.
fn spelled() -> Vec<Case> {
    named(vec![
        ("t_bare", field(r#"#[serde(deserialize_with = "NAME")]"#)),
        (
            "t_path",
            field(r#"#[serde(deserialize_with = "codec::NAME")]"#),
        ),
        ("t_self", field(r#"#[serde(default = "Self::NAME")]"#)),
        ("t_ser", field(r#"#[serde(serialize_with = "NAME")]"#)),
        ("t_skip", field(r#"#[serde(skip_serializing_if = "NAME")]"#)),
        ("t_getter", field(r#"#[serde(getter = "NAME")]"#)),
        ("t_raw", field(r##"#[serde(default = r#"NAME"#)]"##)),
        ("t_escape", field(r#"#[serde(default = "\x74_escape")]"#)),
        (
            "t_cfg_attr",
            field(r#"#[cfg_attr(feature = "x", serde(default = "NAME"))]"#),
        ),
        (
            "t_container",
            "// line 1\n#[serde(default = \"NAME\")]\npub struct Row;\n".into(),
        ),
        (
            "t_variant",
            "pub enum Row {\n    #[serde(deserialize_with = \"NAME\")]\n    A(u8),\n}\n".into(),
        ),
        ("t_builder", field(r#"#[builder(default = "NAME()")]"#)),
        // Prime2's compiled witnesses on #1815: a program can bind these names to its macro.
        (
            "t_test_macro",
            "use attrs::callback as test;\n#[test(\"NAME\")]\npub fn row() {}\n".into(),
        ),
        (
            "t_test_helper",
            "#[derive(attrs::Probe)]\n#[test = \"NAME\"]\npub struct Row;\n".into(),
        ),
        (
            "t_rustfmt",
            "extern crate rustfmt;\n#[rustfmt::callback(\"NAME\")]\npub fn row() {}\n".into(),
        ),
        (
            "t_clippy",
            "extern crate clippy;\n#[clippy::callback(\"NAME\")]\npub fn row() {}\n".into(),
        ),
    ])
}

/// None of these holds the target: built-in attributes, and strings that spell something else.
fn unspelled() -> Vec<Case> {
    named(vec![
        ("t_doc", field(r#"#[doc = "calls NAME"]"#)),
        ("t_rename", field(r#"#[serde(rename = "id")]"#)),
        ("t_longer", field(r#"#[serde(default = "NAME_more")]"#)),
        ("t_cfg", field(r#"#[cfg(feature = "NAME")]"#)),
        (
            "t_predicate",
            field(r#"#[cfg_attr(feature = "NAME", serde(default))]"#),
        ),
        ("t_note", field(r#"#[deprecated(note = "use NAME")]"#)),
        // The literal's own prefix spells nothing.
        ("br", field(r##"#[serde(default = br#"id"#)]"##)),
        ("t_with", field(r#"#[serde(with = "codec")]"#)),
    ])
}

/// These name a type, which references read.
fn types() -> Vec<Case> {
    named(vec![
        ("WireFrom", field(r#"#[serde(from = "NAME")]"#)),
        ("WireInto", field(r#"#[serde(into = "NAME")]"#)),
        (
            "WireTry",
            field(r#"#[serde(try_from = "crate::Vec<NAME>")]"#),
        ),
        ("WireRemote", field(r#"#[serde(remote = "NAME")]"#)),
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_attribute_string_that_spells_the_name_is_not_complete() {
    let (spelled, unspelled, types) = (spelled(), unspelled(), types());
    let mut lib = String::new();
    let mut files = vec![(
        "Cargo.toml".to_owned(),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_owned(),
    )];
    for (name, text) in spelled.iter().chain(&unspelled).chain(&types) {
        let module = format!("m_{}", name.to_lowercase());
        lib += &format!("pub mod {module};\n");
        lib += &if name.starts_with("Wire") {
            format!("pub struct {name};\n")
        } else {
            format!("pub fn {name}() {{}}\n")
        };
        files.push((format!("src/{module}.rs"), text.clone()));
    }
    // `with = "codec"` calls these by names no text spells: the `procMacros` limit.
    lib += "pub mod codec { pub fn serialize() {} pub fn deserialize() {} }\n";
    files.push(("src/lib.rs".into(), lib));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut explorer = checkout.session(ToolSet::Default);

    for (name, holds) in spelled
        .iter()
        .map(|(name, _)| (*name, true))
        .chain(unspelled.iter().map(|(name, _)| (*name, false)))
        .chain([("codec::serialize", false), ("codec::deserialize", false)])
    {
        let key = format!("src/lib.rs::{name}");
        let calls = session.ask(
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":key}),
        );
        let graph = session.ask(
            "trellis_call_graph",
            json!({"schemaVersion":1,"lookupKey":key,"direction":"callers","depth":1,
                "maxNodes":8,"maxCalls":100}),
        );
        let explore =
            explorer.explore(json!({"schemaVersion":1,"target":key,"aspects":["callers"]}));
        let callers = &section(&explore, "callers")["meta"]["completeness"];
        let incoming = &calls["data"]["completeness"];
        let status = if holds { "textual" } else { "complete" };
        let candidates = if holds {
            json!([{"path":format!("src/m_{name}.rs"),"line":2,"cause":"literal",
                "region":"attribute","unverified":true}])
        } else {
            json!([])
        };
        for answer in [incoming, callers] {
            assert_eq!(answer["status"], status, "{name} {answer}");
        }
        assert_eq!(incoming["gapCandidates"], candidates, "{name} {incoming}");
        // A compact Explore answer keeps each place and its cause (#1852).
        let places: Vec<Value> = candidates
            .as_array()
            .unwrap()
            .iter()
            .map(|row| json!({"path":row["path"],"line":row["line"],"cause":row["cause"]}))
            .collect();
        assert_eq!(
            callers.get("gapCandidates").unwrap_or(&json!([])),
            &json!(places),
            "{name} {callers}"
        );
        assert!(
            incoming["limits"]
                .as_array()
                .unwrap()
                .contains(&json!("procMacros"))
        );
        let graph = &graph["data"]["completeness"];
        assert_eq!(
            graph["status"],
            if holds { "partial" } else { "complete" },
            "{name} {graph}"
        );
        let gaps = json!({"gapDocuments":u64::from(holds)});
        assert_eq!(calls["data"]["referenceCoverage"], gaps, "{name}");
    }
    for (name, _) in &types {
        let calls = session.ask(
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":format!("src/lib.rs::{name}")}),
        );
        assert_eq!(
            calls["data"]["referenceCoverage"],
            json!({"gapDocuments":1}),
            "{name} {calls}"
        );
    }
}
