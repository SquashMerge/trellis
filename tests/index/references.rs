use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{Arc, atomic::AtomicBool};
use trellis::{
    indexer::{IndexOptions, index_workspace_with_native},
    model::IndexPin,
    references::{self, DocumentInput, Projection, Snapshot},
};

fn snapshot(files: &[(&str, &str)]) -> Snapshot {
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (*path, text.as_bytes().to_vec()))
        .collect();
    snapshot_with(&files, IndexOptions::new(Default::default()).max_file_bytes)
}
/// A snapshot as a store read builds it, of files of any bytes captured with this size cap.
fn snapshot_with(files: &[(&str, Vec<u8>)], max_file_bytes: u64) -> Snapshot {
    let root = tempfile::tempdir().unwrap();
    for (path, bytes) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let mut options = IndexOptions::new(root.path().to_owned());
    options.max_file_bytes = max_file_bytes;
    let (graph, native) = index_workspace_with_native(
        &options,
        &identity.record_id,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let documents = graph
        .files
        .into_iter()
        .map(|file| {
            let key = native
                .revision
                .documents
                .iter()
                .find(|d| d.key.path == file.path)
                .unwrap()
                .key
                .clone();
            let declarations = native
                .declarations
                .iter()
                .filter(|d| *d.document == key)
                .cloned()
                .collect();
            let calls = native
                .calls
                .iter()
                .filter(|c| *c.document == key)
                .cloned()
                .collect();
            DocumentInput {
                semantic: Default::default(),
                key,
                file,
                declarations,
                calls,
            }
        })
        .collect();
    // The store names a skipped file (#576) by its coverage diagnostic.
    let evidence_gaps = native
        .coverage
        .iter()
        .filter_map(|coverage| {
            let diagnostic = coverage.diagnostic.as_deref()?;
            let reason = if diagnostic.starts_with("source is larger than --max-file-bytes") {
                "oversized"
            } else if diagnostic.starts_with("source is not UTF-8") {
                "not_utf8"
            } else {
                return None;
            };
            let key = native
                .revision
                .documents
                .iter()
                .find(|d| d.key.path == coverage.document_path)?
                .key
                .clone();
            Some((key, reason))
        })
        .collect();
    Snapshot {
        pin: IndexPin {
            index_generation: uuid::Uuid::new_v4(),
            index_revision: 7,
        },
        documents,
        manifests: Vec::new(),
        root_tsconfig: None,
        specifiers: Default::default(),
        evidence_gaps,
        unparsed: Default::default(),
    }
}
// Snapshot construction is outside the deadline. Each run covers references and
// rules with one shared absolute deadline, including the final serialization.
// The deadline is a hang backstop only; check speed is measured separately (#377).
fn scaled_checkout_projection(input: &Snapshot, sample_limit: usize) -> Value {
    let config = trellis::rules::parse(
        r#"version=1
[layers.checkout]
order=0
paths=["**"]
[roles.inherited]
select={extends="Base"}
[roles.any]
select={paths=["**"]}
[[rules]]
id="inherited-calls"
for_each="inherited"
require=[{calls="any"}]
"#,
    )
    .unwrap();
    let run = |workers: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut check = || {
            anyhow::ensure!(std::time::Instant::now() < deadline, "deadline_exceeded");
            Ok(())
        };
        #[cfg(feature = "test-support")]
        let projection =
            references::project_with_workers(input, &[], sample_limit, workers, &mut check)
                .unwrap();
        #[cfg(not(feature = "test-support"))]
        let projection = {
            let _ = workers;
            references::project(input, &[], sample_limit, &mut check).unwrap()
        };
        assert_eq!(projection.data["counts"]["scannedDocuments"], 500);
        #[cfg(feature = "test-support")]
        let rules = trellis::rules::evaluate_with_workers(
            &config,
            input,
            &projection,
            &[],
            workers,
            &mut check,
        )
        .unwrap();
        #[cfg(not(feature = "test-support"))]
        let rules = trellis::rules::evaluate(&config, input, &projection, &[], &mut check).unwrap();
        assert!(rules["unassigned"].as_array().unwrap().is_empty());
        assert!(!rules["instances"].as_array().unwrap().is_empty());
        let bytes = (
            serde_json::to_vec(&projection.data).unwrap(),
            serde_json::to_vec(&rules).unwrap(),
        );
        check().unwrap();
        (projection.data, bytes)
    };
    let (serial, serial_bytes) = run(1);
    #[cfg(feature = "test-support")]
    {
        let (_, parallel_bytes) = run(4);
        assert_eq!(
            serial_bytes.0, parallel_bytes.0,
            "reference output changed with workers"
        );
        assert_eq!(
            serial_bytes.1, parallel_bytes.1,
            "rule output changed with workers"
        );
    }
    #[cfg(not(feature = "test-support"))]
    let _ = serial_bytes;
    serial
}

fn project(snapshot: &Snapshot) -> Value {
    references::project(snapshot, &[], 20, &mut || Ok(()))
        .unwrap()
        .data
}
fn edge<'a>(data: &'a Value, role: &str, source: &str, target: &str) -> &'a Value {
    data[role]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["source"]["path"] == source && e["target"]["path"] == target)
        .unwrap()
}

fn project_rust_source(snapshot: &Snapshot, limit: usize) -> Value {
    references::project(snapshot, &["src/lib.rs".into()], limit, &mut || Ok(()))
        .unwrap()
        .data
}
fn has_edge(data: &Value, source: &str, target: &str) -> bool {
    data["production"]
        .as_array()
        .unwrap()
        .iter()
        .any(|pair| pair["source"]["path"] == source && pair["target"]["path"] == target)
}
fn module_paths(data: &Value) -> Vec<&str> {
    data["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|module| module["identity"]["path"].as_str().unwrap())
        .collect()
}

#[test]
fn references_javascript_export_star_forwards_to_native_declaration_owner() {
    let source = "export * from './facade.js';\n";
    let input = snapshot(&[
        ("use.js", source),
        ("facade.js", "export { value } from './provider.js';\n"),
        ("provider.js", "export function value() {}\n"),
    ]);
    let data = references::project(&input, &["use.js".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert!(has_edge(&data, "use.js", "provider.js"), "{data}");
    assert!(!has_edge(&data, "use.js", "facade.js"), "{data}");
    let pair = edge(&data, "production", "use.js", "provider.js");
    assert_eq!(pair["count"], 1);
    assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
    let site = &pair["sites"][0];
    assert_eq!(site["range"]["start"], 0);
    assert_eq!(site["range"]["end"], source.trim_end().len());
    assert_eq!(site["spelling"], source.trim_end());
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_python_direct_root_wildcard_expands_public_declaration_owner() {
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        ("provider.py", "def public_name():\n    pass\n"),
    ]);
    let data = references::project(&input, &["use.py".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert!(has_edge(&data, "use.py", "provider.py"), "{data}");
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_java_direct_package_wildcard_expands_public_type_owner() {
    let input = snapshot(&[
        ("app/Use.java", "package app; import pkg.*; class Use {}"),
        ("types/Thing.java", "package pkg; public class Thing {}"),
    ]);
    let data = references::project(&input, &["app/Use.java".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert!(
        has_edge(&data, "app/Use.java", "types/Thing.java"),
        "{data}"
    );
    assert_eq!(
        edge(&data, "production", "app/Use.java", "types/Thing.java")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_rust_direct_wildcard_expands_public_declaration_owner() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; use crate::m::*; fn user() { a(); }"),
        ("src/m.rs", "pub fn a() {}"),
    ]);
    let data = project(&input);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/m.rs")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert!(data["unresolved"].as_array().unwrap().is_empty());
}

/// #988: a site under a `#[cfg(test)]` statement, block, match arm or `use` item is test even
/// though no stored declaration covers it. Only the Decision 0011 markers count.
#[test]
fn references_rust_cfg_test_syntax_without_a_declaration_is_test() {
    let source = r#"
mod store;
#[cfg(test)]
use crate::store::imported;
fn production() {
    #[cfg(test)]
    let _fault = crate::store::statement();
    // A comment or another attribute between the marker and its item changes nothing.
    #[cfg(all(test, unix))]
    #[allow(unused)]
    { crate::store::block(); }
    match 1 { #[cfg(test)] 2 => crate::store::arm(), _ => crate::store::plain_arm() }
    #[cfg(any(test, unix))]
    crate::store::any_test();
    #[cfg(not(test))]
    crate::store::not_test();
    #[cfg(feature = "test-support")]
    crate::store::feature();
    crate::store::after();
}
struct Fields {
    #[cfg(test)]
    hook: crate::store::Hook,
    plain: crate::store::Plain,
}
"#;
    let input = snapshot(&[
        ("src/lib.rs", source),
        (
            "src/store.rs",
            "pub fn imported() {} pub fn statement() {} pub fn block() {} pub fn arm() {} \
             pub fn plain_arm() {} pub fn any_test() {} pub fn not_test() {} pub fn feature() {} \
             pub fn after() {} pub struct Hook; pub struct Plain;",
        ),
    ]);
    let data = project(&input);
    let spellings = |role: &str| -> Vec<String> {
        let mut found: Vec<_> = edge(&data, role, "src/lib.rs", "src/store.rs")["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| {
                assert_eq!(
                    site["role"],
                    if role == "tests" {
                        "test"
                    } else {
                        "production"
                    }
                );
                site["spelling"].as_str().unwrap().to_owned()
            })
            .collect();
        found.sort();
        found
    };
    assert_eq!(
        spellings("tests"),
        [
            "crate::store::Hook",
            "crate::store::arm",
            "crate::store::block",
            "crate::store::statement"
        ]
    );
    assert_eq!(
        spellings("production"),
        [
            "crate::store::Plain",
            "crate::store::after",
            "crate::store::any_test",
            "crate::store::feature",
            "crate::store::not_test",
            "crate::store::plain_arm"
        ]
    );
    // The conditional `use` stays unresolved, now as a test site.
    let unresolved = data["unresolved"].as_array().unwrap();
    assert_eq!(unresolved.len(), 1, "{data}");
    assert_eq!(unresolved[0]["site"]["spelling"], "crate::store::imported");
    assert_eq!(unresolved[0]["site"]["role"], "test");
}

/// #988 review: every shape in which the pinned grammar attaches an attribute. In each row
/// the reference to `T` is under `#[cfg(test)]` and the reference to `P` beside it is not.
#[test]
fn references_rust_cfg_test_reaches_every_attribute_shape() {
    let shapes = [
        (
            "struct-expression field",
            "fn f() -> S { S { #[cfg(test)] a: crate::store::T, b: crate::store::P } }",
        ),
        (
            "tuple-struct field after a visibility",
            "struct S(#[cfg(test)] pub crate::store::T, pub crate::store::P);",
        ),
        (
            "tuple-struct field",
            "struct S(#[cfg(test)] crate::store::T, crate::store::P);",
        ),
        (
            "named field after a visibility",
            "struct S { #[cfg(test)] pub a: crate::store::T, pub b: crate::store::P }",
        ),
        (
            "enum variant",
            "enum E { #[cfg(test)] A(crate::store::T), B(crate::store::P) }",
        ),
        (
            "parameter",
            "fn f(#[cfg(test)] a: crate::store::T, b: crate::store::P) {}",
        ),
        (
            "generic parameter",
            "fn f<#[cfg(test)] A: crate::store::T, B: crate::store::P>() {}",
        ),
        (
            "argument",
            "fn f() { g(#[cfg(test)] crate::store::T, crate::store::P); }",
        ),
        (
            "array element",
            "fn f() { let _ = [#[cfg(test)] crate::store::T, crate::store::P]; }",
        ),
        (
            "tuple element",
            "fn f() { let _ = (#[cfg(test)] crate::store::T, crate::store::P); }",
        ),
        (
            "expression statement",
            "fn f() { #[cfg(test)] crate::store::T; crate::store::P; }",
        ),
        (
            "match arm",
            "fn f() { match 1 { #[cfg(test)] 1 => crate::store::T, _ => crate::store::P } }",
        ),
        (
            "inner attribute of a function body",
            "fn f() { #![cfg(test)] crate::store::T; } fn g() { crate::store::P; }",
        ),
        (
            "inner attribute of a block",
            "fn f() { { #![cfg(test)] crate::store::T; } crate::store::P; }",
        ),
    ];
    for (shape, source) in shapes {
        let input = snapshot(&[
            ("src/lib.rs", &format!("mod store;\n{source}\n")),
            ("src/store.rs", "pub struct T; pub struct P;"),
        ]);
        let data = project(&input);
        let spellings = |role: &str| -> Vec<&str> {
            data[role]
                .as_array()
                .unwrap()
                .iter()
                .filter(|pair| pair["target"]["path"] == "src/store.rs")
                .flat_map(|pair| pair["sites"].as_array().unwrap())
                .filter(|site| site["relationKind"] != "import")
                .map(|site| site["spelling"].as_str().unwrap())
                .collect()
        };
        assert_eq!(spellings("tests"), ["crate::store::T"], "{shape}: {data}");
        assert_eq!(
            spellings("production"),
            ["crate::store::P"],
            "{shape}: {data}"
        );
    }
}

/// #988: a read that names test features reports the production sites under their gates as
/// test. Without the name, and for any other gate, nothing changes.
#[test]
fn references_rust_named_test_feature_gates_are_test_at_read_time() {
    let source = r#"
mod store;
mod gated;
fn production() {
    crate::store::plain();
    #[cfg(feature = "test-support")]
    crate::store::statement();
    crate::store::plain();
    match 1 { #[cfg( feature="test-support" )] 2 => crate::store::arm(), _ => {} }
    #[cfg(any(test, feature = "test-support"))]
    crate::store::any_test();
    #[cfg(any(feature = "test-support", test))]
    crate::store::any_test();
    #[cfg(feature = "other")]
    crate::store::other();
    #[cfg(not(feature = "test-support"))]
    crate::store::negated();
    #[cfg(all(feature = "test-support", unix))]
    crate::store::all();
    #[cfg(any(feature = "test-support", unix))]
    crate::store::any_other();
}
#[cfg(feature = "test-support")]
fn seam() { crate::store::seam(); }
mod inline {
    #![cfg(feature = "test-support")]
    fn f() { crate::store::inline(); }
}
"#;
    let input = snapshot(&[
        ("src/lib.rs", source),
        (
            "src/gated.rs",
            "//! Fixtures.\n#![cfg(feature = \"test-support\")]\nfn f() { crate::store::file(); }",
        ),
        (
            "src/store.rs",
            "pub fn plain() {} pub fn statement() {} pub fn arm() {} pub fn any_test() {} \
             pub fn other() {} pub fn negated() {} pub fn all() {} pub fn any_other() {} \
             pub fn seam() {} pub fn inline() {} pub fn file() {}",
        ),
    ]);
    let read = |features: &[&str]| {
        let features: Vec<String> = features.iter().map(|f| (*f).to_owned()).collect();
        references::project_where(&input, &[], None, None, &features, 20, &mut || Ok(()))
            .unwrap()
            .data
    };
    let spellings = |data: &Value, role: &str, source: &str| -> Vec<String> {
        data[role]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pair| pair["source"]["path"] == source)
            .flat_map(|pair| pair["sites"].as_array().unwrap())
            .map(|site| {
                assert_eq!(
                    site["role"],
                    if role == "tests" {
                        "test"
                    } else {
                        "production"
                    }
                );
                site["spelling"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("crate::store::")
                    .to_owned()
            })
            .collect()
    };

    // No key: today's answer exactly, in the stored order.
    let default = read(&[]);
    assert_eq!(default, project(&input));
    assert_eq!(default, read(&["unused"]));
    assert!(default["tests"].as_array().unwrap().is_empty());
    assert_eq!(
        spellings(&default, "production", "src/lib.rs"),
        [
            "plain",
            "statement",
            "plain",
            "arm",
            "any_test",
            "any_test",
            "other",
            "negated",
            "all",
            "any_other",
            "seam",
            "inline"
        ]
    );
    let production = edge(&default, "production", "src/lib.rs", "src/store.rs");
    assert_eq!(production["count"], 12);
    assert_eq!(production["kindCounts"]["call"], 12);

    let named = read(&["test-support"]);
    assert_eq!(
        spellings(&named, "production", "src/lib.rs"),
        ["plain", "plain", "other", "negated", "all", "any_other"]
    );
    assert_eq!(
        spellings(&named, "tests", "src/lib.rs"),
        ["statement", "arm", "any_test", "any_test", "seam", "inline"]
    );
    assert_eq!(spellings(&named, "tests", "src/gated.rs"), ["file"]);
    assert!(spellings(&named, "production", "src/gated.rs").is_empty());
    let production = edge(&named, "production", "src/lib.rs", "src/store.rs");
    let tests = edge(&named, "tests", "src/lib.rs", "src/store.rs");
    assert_eq!(production["count"], 6);
    assert_eq!(tests["count"], 6);
    assert_eq!(tests["kindCounts"]["call"], 6);
    // Only the roles move: the same sites are scanned and mapped.
    assert_eq!(named["counts"], default["counts"]);
    assert_eq!(named["modules"], default["modules"]);
    // A second named feature marks its own gates too.
    assert_eq!(
        spellings(
            &read(&["other", "test-support"]),
            "production",
            "src/lib.rs"
        ),
        ["plain", "plain", "negated", "all", "any_other"]
    );
}

/// #988: a named feature's gate is read in the attribute shapes the `cfg(test)` walk reads.
#[test]
fn references_rust_named_test_feature_gates_reach_owned_and_field_attributes() {
    for (shape, source) in [
        (
            "struct-expression field",
            "fn f() -> S { S { #[cfg(feature = \"fx\")] a: crate::store::T, b: crate::store::P } }",
        ),
        (
            "tuple-struct field after a visibility",
            "struct S(#[cfg(feature = \"fx\")] pub crate::store::T, pub crate::store::P);",
        ),
        (
            "inner attribute of a block",
            "fn f() { { #![cfg(feature = \"fx\")] crate::store::T; } crate::store::P; }",
        ),
    ] {
        let input = snapshot(&[
            ("src/lib.rs", &format!("mod store;\n{source}\n")),
            ("src/store.rs", "pub struct T; pub struct P;"),
        ]);
        let data =
            references::project_where(&input, &[], None, None, &["fx".to_owned()], 20, &mut || {
                Ok(())
            })
            .unwrap()
            .data;
        let spellings = |role: &str| -> Vec<&str> {
            data[role]
                .as_array()
                .unwrap()
                .iter()
                .filter(|pair| pair["target"]["path"] == "src/store.rs")
                .flat_map(|pair| pair["sites"].as_array().unwrap())
                .filter(|site| site["relationKind"] != "import")
                .map(|site| site["spelling"].as_str().unwrap())
                .collect()
        };
        assert_eq!(spellings("tests"), ["crate::store::T"], "{shape}: {data}");
        assert_eq!(
            spellings("production"),
            ["crate::store::P"],
            "{shape}: {data}"
        );
    }
}

/// #988 review: a gate names its feature by the literal's exact value. Whitespace inside the
/// quotes is part of the value, so such a gate stays production beside the valid one.
#[test]
fn references_rust_test_feature_literal_is_matched_exactly() {
    let source = r#"
mod store;
fn f() {
    #[cfg(feature = "test-support")]
    crate::store::direct();
    #[cfg( any( test , feature="test-support" ) )]
    crate::store::any_form();
    #[cfg(feature = "test -support")]
    crate::store::inner_space();
    #[cfg(feature = " test-support")]
    crate::store::leading_space();
    #[cfg(feature = "test-support ")]
    crate::store::trailing_space();
    #[cfg(any(test, feature = "test -support"))]
    crate::store::any_inner_space();
    #[cfg(any(feature = " test-support", test))]
    crate::store::any_leading_space();
    #[cfg(any(test, feature = "test-support "))]
    crate::store::any_trailing_space();
    #[cfg(not(feature = "test-support"))]
    crate::store::negated();
}
"#;
    let input = snapshot(&[
        ("src/lib.rs", source),
        (
            "src/store.rs",
            "pub fn direct() {} pub fn any_form() {} pub fn inner_space() {} \
             pub fn leading_space() {} pub fn trailing_space() {} pub fn any_inner_space() {} \
             pub fn any_leading_space() {} pub fn any_trailing_space() {} pub fn negated() {}",
        ),
    ]);
    let data = references::project_where(
        &input,
        &[],
        None,
        None,
        &["test-support".to_owned()],
        20,
        &mut || Ok(()),
    )
    .unwrap()
    .data;
    let spellings = |role: &str| -> Vec<&str> {
        edge(&data, role, "src/lib.rs", "src/store.rs")["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| {
                site["spelling"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("crate::store::")
            })
            .collect()
    };
    assert_eq!(spellings("tests"), ["direct", "any_form"], "{data}");
    assert_eq!(
        spellings("production"),
        [
            "inner_space",
            "leading_space",
            "trailing_space",
            "any_inner_space",
            "any_leading_space",
            "any_trailing_space",
            "negated"
        ],
        "{data}"
    );
}

/// #986: a private glob maps only the names its scope uses. A re-exporting glob still exposes
/// every name.
#[test]
fn references_rust_private_glob_maps_only_the_names_its_scope_uses() {
    let input = snapshot(&[
        ("src/lib.rs", "mod parent; mod upper;"),
        (
            "src/parent.rs",
            "mod direct; mod in_macro; mod local_only; mod unused; mod facade; \
             pub use crate::upper::{NOTE, helper}; pub fn local() {}",
        ),
        (
            "src/parent/direct.rs",
            "use super::*; fn f() -> &'static str { NOTE }",
        ),
        (
            "src/parent/in_macro.rs",
            "use super::*; fn f() { let _ = format!(\"{}\", helper()); }",
        ),
        (
            "src/parent/local_only.rs",
            "use super::*; fn f() { local(); }",
        ),
        // A name in a comment or a string is not a use: NOTE "helper"
        (
            "src/parent/unused.rs",
            "use super::*; // NOTE\nfn f() -> &'static str { \"helper local\" }",
        ),
        ("src/parent/facade.rs", "pub use super::*;"),
        (
            "src/upper.rs",
            "pub const NOTE: &str = \"\"; pub fn helper() {}",
        ),
    ]);
    let data = project(&input);
    for (source, upper, parent) in [
        ("src/parent/direct.rs", true, false),
        ("src/parent/in_macro.rs", true, false),
        ("src/parent/local_only.rs", false, true),
        ("src/parent/unused.rs", false, false),
        ("src/parent/facade.rs", true, true),
    ] {
        assert_eq!(has_edge(&data, source, "src/upper.rs"), upper, "{source}");
        assert_eq!(has_edge(&data, source, "src/parent.rs"), parent, "{source}");
    }
    let site = &edge(&data, "production", "src/parent/direct.rs", "src/upper.rs")["sites"][0];
    assert_eq!(site["relationKind"], "import");
    assert_eq!(site["spelling"], "super::*");
    let unresolved: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unknown| {
            (
                unknown["source"]["path"].as_str().unwrap(),
                unknown["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        unresolved,
        [("src/parent/unused.rs", "rust_wildcard_unused")],
        "{data}"
    );
}

/// #986 review: `r#name` and `name` are one identifier on both sides of the comparison, so a
/// raw-identifier export reached through a private glob is used however its use spells it,
/// in a macro's arguments too. A path keyword is never a use of a name.
#[test]
fn references_rust_private_glob_matches_raw_identifiers_either_way() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod upper; mod raw; mod raw_macro; mod raw_use; mod plain_use; mod keywords;",
        ),
        ("src/raw.rs", "use crate::upper::*; fn f() { r#type(); }"),
        (
            "src/raw_macro.rs",
            "use crate::upper::*; fn f() { let _ = format!(\"{:?}\", r#type()); }",
        ),
        (
            "src/raw_use.rs",
            "use crate::upper::*; fn f() { r#tight(); }",
        ),
        (
            "src/plain_use.rs",
            "use crate::upper::*; fn f() { loose(); }",
        ),
        (
            "src/keywords.rs",
            "use crate::upper::*; struct S; impl S { fn f(&self) -> Self { let _ = self; crate::m!(self, Self, crate, super) } }",
        ),
        (
            "src/upper.rs",
            "pub fn r#type() {} pub fn r#loose() {} pub fn tight() {}",
        ),
    ]);
    let data = project(&input);
    for (source, upper) in [
        ("src/raw.rs", true),
        ("src/raw_macro.rs", true),
        ("src/raw_use.rs", true),
        ("src/plain_use.rs", true),
        ("src/keywords.rs", false),
    ] {
        assert_eq!(
            has_edge(&data, source, "src/upper.rs"),
            upper,
            "{source}: {data}"
        );
    }
    let unused: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|unknown| unknown["reason"] == "rust_wildcard_unused")
        .map(|unknown| unknown["source"]["path"].as_str().unwrap())
        .collect();
    assert_eq!(unused, ["src/keywords.rs"], "{data}");
}

#[test]
fn references_count_maximal_paths_and_use_stored_roles() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            r#"
mod store;
fn production() { crate::store::run(); crate::store::run(); }
#[cfg(test)] mod tests { fn helper() { crate::store::run(); } }
#[cfg(feature = "test-support")] fn seam() { crate::store::run(); }
// crate::store::comment();
const TEXT: &str = "crate::store::string()";
fn opaque() { some_macro!(crate::store::inside()); }
"#,
        ),
        ("src/store.rs", "pub fn run() {}"),
    ]);
    let data = project(&input);
    let production = edge(&data, "production", "src/lib.rs", "src/store.rs");
    assert_eq!(production["count"], 3);
    assert_eq!(
        edge(&data, "tests", "src/lib.rs", "src/store.rs")["count"],
        1
    );
    assert_eq!(production["evidenceTier"], "syntax");
    assert_eq!(data["semanticComplete"], false);
    for site in production["sites"].as_array().unwrap() {
        assert_eq!(site["role"], "production");
        assert!(site["callId"].as_str().unwrap().starts_with("occ:v2:"));
        assert!(site["lines"]["start"].as_u64().unwrap() > 0);
        // Structural sites carry no binding proof (#523).
        assert_eq!(site["mapping"], "structural");
        assert!(site["provenanceId"].is_null());
    }
}

#[test]
fn references_sample_limit_does_not_change_exact_counts_and_source_filter_keeps_targets() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod store; fn f() { crate::store::one(); crate::store::two(); }",
        ),
        ("src/store.rs", "pub fn one() {} pub fn two() {}"),
    ]);
    let data = references::project(&input, &["src/lib.rs".into()], 1, &mut || Ok(()))
        .unwrap()
        .data;
    let pair = edge(&data, "production", "src/lib.rs", "src/store.rs");
    assert_eq!(pair["count"], 2);
    assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
    assert_eq!(pair["omittedSites"], 1);
    assert_eq!(data["modules"].as_array().unwrap().len(), 2);
    assert_eq!(data["counts"]["scannedDocuments"], 1);
    assert_eq!(project(&input), project(&input));
}

#[test]
fn calls_are_sampled_first_past_the_fiftieth_site() {
    let signatures: String = (0..55)
        .map(|i| format!("fn s{i}(_: crate::high::T) {{}}\n"))
        .collect();
    let input = snapshot(&[
        (
            "src/low.rs",
            &format!("{signatures}fn caller() {{ crate::high::f(); }}\n"),
        ),
        ("src/high.rs", "pub struct T; pub fn f() {}"),
        ("src/lib.rs", "mod high; mod low;"),
    ]);
    for limit in [50, 5] {
        let data = references::project(&input, &[], limit, &mut || Ok(()))
            .unwrap()
            .data;
        let pair = edge(&data, "production", "src/low.rs", "src/high.rs");
        let sites = pair["sites"].as_array().unwrap();
        assert_eq!(sites[0]["relationKind"], "call");
        assert_eq!(sites[0]["spelling"], "crate::high::f");
        assert_eq!(sites.len(), limit);
        assert_eq!(pair["count"], 56);
        assert_eq!(pair["omittedSites"], 56 - limit);
        let counts = &pair["kindCounts"];
        assert_eq!(counts["call"], 1);
        assert_eq!(counts["type"], 0);
        assert_eq!(counts["import"], 0);
        assert_eq!(counts["reference"], 55);
        let sum: u64 = ["call", "type", "import", "reference"]
            .iter()
            .map(|kind| counts[*kind].as_u64().unwrap())
            .sum();
        assert_eq!(sum, pair["count"].as_u64().unwrap());
    }
}

#[test]
fn references_filtered_closure_keeps_selected_sources_and_both_role_destinations() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod store; mod helper; fn f() { crate::store::run(); } #[cfg(test)] mod tests { fn t() { crate::helper::run(); } }",
        ),
        ("src/store.rs", "pub fn run() {}"),
        ("src/helper.rs", "pub fn run() {}"),
        ("src/unrelated.rs", "pub fn unused() {}"),
    ]);
    let data = references::project(&input, &["src/lib.rs".into()], 1, &mut || Ok(()))
        .unwrap()
        .data;
    let paths: Vec<_> = data["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["identity"]["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["src/helper.rs", "src/lib.rs", "src/store.rs"]);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/store.rs")["count"],
        1
    );
    assert_eq!(
        edge(&data, "tests", "src/lib.rs", "src/helper.rs")["count"],
        1
    );
    for module in data["modules"].as_array().unwrap() {
        let path = module["identity"]["path"].as_str().unwrap();
        let doc = input.documents.iter().find(|d| d.key.path == path).unwrap();
        let root = doc
            .declarations
            .iter()
            .find(|d| d.kind == "module" && d.ancestors.is_empty())
            .unwrap();
        assert_eq!(module["revisionId"], *root.revision_id);
        assert_eq!(module["contentHash"], doc.file.hash);
        assert_eq!(module["provenanceId"], *root.provenance_id);
        assert_eq!(module["identity"]["sid"], root.syntax_id);
    }
}

#[test]
fn references_filtered_resolution_keeps_unselected_ambiguity_and_rust_layout() {
    let input = snapshot(&[
        ("web/a.js", "import './b';"),
        ("web/b.js", ""),
        ("web/b.mjs", ""),
        ("src/lib.rs", "mod store; fn f() { crate::store::run(); }"),
        ("src/store.rs", "pub fn run() {}"),
        ("src/layout.rs", r#"#[path = "other.rs"] mod store;"#),
    ]);
    let data = references::project(
        &input,
        &["web/a.js".into(), "src/lib.rs".into()],
        1,
        &mut || Ok(()),
    )
    .unwrap()
    .data;
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/store.rs")["count"],
        1
    );
    let mut reasons: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["reason"].as_str().unwrap())
        .collect();
    reasons.sort_unstable();
    assert_eq!(reasons, ["module_path_ambiguous"]);
    assert_eq!(data["modules"].as_array().unwrap().len(), 3);
}

#[test]
fn references_relative_imports_and_java_unresolved_are_honest() {
    let input = snapshot(&[
        (
            "web/a.js",
            "import './b.js'; export { x } from './b.js'; import(dynamic);",
        ),
        ("web/b.js", "export const x = 1;"),
        (
            "pkg/a.py",
            "from .b import x\nfrom . import b\nimport external\n",
        ),
        ("pkg/b.py", "x = 1\n"),
        ("pkg/__init__.py", ""),
        ("A.java", "import example.B; class A { example.B value; }"),
    ]);
    let data = project(&input);
    assert_eq!(
        edge(&data, "production", "web/a.js", "web/b.js")["count"],
        2
    );
    assert_eq!(
        edge(&data, "production", "pkg/a.py", "pkg/b.py")["count"],
        2
    );
    let reasons: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["reason"].as_str().unwrap())
        .collect();
    // `from . import b` names the submodule, not the package's initializer (#1956).
    assert!(!has_edge(&data, "pkg/a.py", "pkg/__init__.py"));
    let python_unknowns: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == "pkg/a.py")
        .collect();
    assert_eq!(python_unknowns.len(), 1);
    assert_eq!(python_unknowns[0]["site"]["spelling"], "external");
    let java_unknowns: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == "A.java")
        .map(|row| row["site"]["spelling"].as_str().unwrap())
        .collect();
    assert_eq!(java_unknowns, ["import example.B;", "example.B"]);
    assert!(reasons.contains(&"dynamic_import_unsupported"));
}

#[test]
fn references_ambiguous_import_files_never_choose_arbitrary_target() {
    let input = snapshot(&[
        ("web/a.js", "import './b';"),
        ("web/b.js", ""),
        ("web/b.mjs", ""),
        ("pkg/a.py", "from .b import x\n"),
        ("pkg/b.py", ""),
        ("pkg/b/__init__.py", ""),
        ("pkg/__init__.py", ""),
    ]);
    let data = project(&input);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 2);
    assert!(
        data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .all(|u| u["reason"] == "module_path_ambiguous")
    );
}

#[test]
fn references_rust_relevant_custom_layout_stays_unresolved() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            r#"#[path = "elsewhere.rs"] mod store; fn f() { crate::store::run(); }"#,
        ),
        ("src/store.rs", "pub fn run() {}"),
        ("src/elsewhere.rs", "pub fn run() {}"),
    ]);
    let data = project(&input);
    // The `#[path]` attribute is a reach site of its own file (#1271); the custom root still
    // proves no module, so the decoy `src/store.rs` is never mapped.
    assert_eq!(rust_targets(&data), ["src/elsewhere.rs"], "{data}");
    assert!(!data["unresolved"].as_array().unwrap().is_empty());
}

/// The targets of every production edge, sorted.
fn rust_targets(data: &Value) -> Vec<&str> {
    let mut targets: Vec<&str> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| edge["target"]["path"].as_str().unwrap())
        .collect();
    targets.sort_unstable();
    targets
}

#[test]
fn references_grouped_imports_are_leaf_sites_not_nested_prefixes() {
    let input = snapshot(&[
        ("src/lib.rs", "mod store; use crate::store::{A, B};"),
        ("src/store.rs", "pub struct A; pub struct B;"),
    ]);
    let data = project(&input);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/store.rs")["count"],
        2
    );
    assert_eq!(data["counts"]["mappedSites"], 2);
}

#[test]
fn references_work_bounds_and_cancellation_fail_atomically() {
    let mut input = snapshot(&[("src/lib.rs", "fn f() {}")]);
    input.documents[0].file.text = " ".repeat(2 * 1024 * 1024 + 1);
    assert!(
        references::project(&input, &[], 20, &mut || Ok(()))
            .unwrap_err()
            .to_string()
            .contains("bounded_work")
    );
    let error =
        references::project(&input, &[], 20, &mut || anyhow::bail!("cancelled")).unwrap_err();
    assert!(error.to_string().contains("cancelled"));
}

#[cfg(feature = "test-support")]
#[test]
fn references_parallel_failures_are_typed_and_atomic() {
    let mut input = snapshot(&[
        (
            "src/lib.rs",
            "mod a; mod b; mod c; fn run() { crate::a::run(); }",
        ),
        ("src/a.rs", "pub fn run() {}"),
        ("src/b.rs", "pub fn run() {}"),
        ("src/c.rs", "pub fn run() {}"),
    ]);
    let last = input
        .documents
        .iter()
        .position(|doc| doc.key.path == "src/c.rs")
        .unwrap();
    input.documents[last].file.text = " ".repeat(2 * 1024 * 1024 + 1);
    for workers in [1, 4] {
        // An Err has no projection: earlier successful files cannot escape.
        let error =
            references::project_with_workers(&input, &[], 5, workers, &mut || Ok(())).unwrap_err();
        assert!(
            error.to_string().starts_with("bounded_work"),
            "workers={workers}: {error:#}"
        );
    }
}

#[test]
fn references_missing_or_ambiguous_owner_never_guesses_production() {
    let mut input = snapshot(&[
        ("src/lib.rs", "mod store; fn f() { crate::store::run(); }"),
        ("src/store.rs", "pub fn run() {}"),
    ]);
    let source = input
        .documents
        .iter_mut()
        .find(|d| d.key.path == "src/lib.rs")
        .unwrap();
    let mut duplicate = source
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("f"))
        .unwrap()
        .clone();
    duplicate.syntax_id = "sid:v1:duplicate".into();
    source.declarations.push(duplicate);
    let data = project(&input);
    assert!(data["production"].as_array().unwrap().is_empty());
    let unknown = &data["unresolved"][0];
    assert_eq!(unknown["reason"], "reference_owner_ambiguous");
    assert!(unknown["site"]["role"].is_null());
    assert!(unknown["site"]["ownerSyntaxId"].is_null());
    let _: Projection = references::project(&input, &[], 20, &mut || Ok(())).unwrap();
}

#[test]
fn references_request_path_globs_use_the_closed_config_grammar() {
    for path in ["src/store.rs", "src/**", "src/*/a?.rs", "**", "a*b"] {
        assert!(references::valid_path_glob(path), "{path:?}");
    }
    for path in [
        "", "/src/a", "src\\a", "a:b", "a\0b", "[ab]", "{a,b}", "!a", "a//b", "a/./b", "a/../b",
        "a**", "**a", "a/***/b",
    ] {
        assert!(!references::valid_path_glob(path), "{path:?}");
    }
    let input = snapshot(&[("src/lib.rs", "fn f() {}")]);
    let error = references::project(&input, &["a**".into()], 20, &mut || Ok(())).unwrap_err();
    assert!(error.to_string().starts_with("invalid_request:"));
}

#[test]
fn references_rust_binary_crate_paths_do_not_map_to_root_modules() {
    let input = snapshot(&[
        ("src/bin/tool.rs", "fn main() { crate::shared::run(); }"),
        ("src/lib.rs", "fn f() { crate::bin::tool::run(); }"),
        ("src/shared.rs", "pub fn run() {}"),
    ]);
    let data = project(&input);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 2);
}

#[test]
fn references_rust_imported_inline_module_maps_owner_not_decoy() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod actual; use crate::actual::store; fn f() { crate::store::run(); }",
        ),
        ("src/actual.rs", "pub mod store { pub fn run() {} }"),
        ("src/store.rs", "pub fn run() {}"),
    ]);
    let data = project(&input);
    assert!(
        !data["production"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["source"]["path"] == "src/lib.rs"
                && edge["target"]["path"] == "src/store.rs")
    );
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/actual.rs")["count"],
        2
    );
    assert!(data["unresolved"].as_array().unwrap().is_empty());
}

#[test]
fn references_rust_spaced_path_attributes_cannot_prove_decoy_file_edges() {
    for source in [
        "#[path\t=\t\"actual.rs\"] mod store; fn f() { crate::store::run(); }",
        "#[path /* chosen module */ = \"actual.rs\"] mod store; fn f() { crate::store::run(); }",
    ] {
        let input = snapshot(&[
            ("src/lib.rs", source),
            ("src/actual.rs", "pub fn run() {}"),
            ("src/store.rs", "pub fn run() {}"),
        ]);
        let data = project(&input);
        // Only the `#[path]` reach site (#1271) maps, to the file it names.
        assert_eq!(rust_targets(&data), ["src/actual.rs"], "{source}: {data}");
        assert!(!data["unresolved"].as_array().unwrap().is_empty());
    }
}

#[test]
fn references_grouped_self_import_does_not_map_a_decoy_file() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod actual; use crate::actual::store::{self}; fn f() { crate::store::run(); }",
        ),
        ("src/actual.rs", "pub mod store;"),
        ("src/actual/store.rs", "pub fn run() {}"),
        ("src/store.rs", "pub fn run() {}"),
    ]);
    let data = project(&input);
    assert!(
        !data["production"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["source"]["path"] == "src/lib.rs"
                && edge["target"]["path"] == "src/store.rs")
    );
    assert!(data["production"].as_array().unwrap().iter().any(|pair| {
        pair["source"]["path"] == "src/lib.rs" && pair["target"]["path"] == "src/actual/store.rs"
    }));
    assert!(data["unresolved"].as_array().unwrap().is_empty());
}

#[test]
fn references_modest_file_with_many_calls_keeps_exact_counts() {
    let source = "mod target;\n".to_owned()
        + &(0..600)
            .map(|i| format!("fn f{i}() {{ {} }}\n", "crate::target::run(); ".repeat(4)))
            .collect::<String>();
    let input = snapshot(&[
        ("src/lib.rs", &source),
        ("src/target.rs", "pub fn run() {}"),
    ]);
    let data = references::project(&input, &[], 1, &mut || Ok(()))
        .unwrap()
        .data;
    let pair = edge(&data, "production", "src/lib.rs", "src/target.rs");
    assert_eq!(pair["count"], 2400);
    assert_eq!(pair["omittedSites"], 2399);
    assert_eq!(data["counts"]["mappedSites"], 2400);
    assert!(data["unresolved"].as_array().unwrap().is_empty());
}

#[test]
fn references_indexed_owners_preserve_linear_selection_and_prefer_exact_calls() {
    let mut input = snapshot(&[
        ("src/lib.rs", "mod target; fn f() { crate::target::run(); }"),
        ("src/target.rs", "pub fn run() {}"),
    ]);
    let source_index = input
        .documents
        .iter()
        .position(|d| d.key.path == "src/lib.rs")
        .unwrap();
    let original = input.documents[source_index].declarations.clone();
    let f = original
        .iter()
        .find(|d| d.name.as_deref() == Some("f"))
        .unwrap()
        .clone();
    for (kind, depth, ambiguous) in [
        ("function", 0, true),
        ("method", 0, false),
        ("module", 0, false),
        ("function", 1, false),
    ] {
        let source = &mut input.documents[source_index];
        source.declarations = original.clone();
        let mut duplicate = f.clone();
        duplicate.syntax_id = "sid:v1:duplicate".into();
        duplicate.kind = kind.into();
        if depth != 0 || kind == "module" {
            duplicate.ancestors.push(f.key.clone());
        }
        source.declarations.push(duplicate);
        let expected = if depth != 0 {
            "sid:v1:duplicate"
        } else {
            &f.syntax_id
        };
        let data = project(&input);
        if ambiguous {
            assert_eq!(data["unresolved"][0]["reason"], "reference_owner_ambiguous");
        } else {
            assert_eq!(
                edge(&data, "production", "src/lib.rs", "src/target.rs")["sites"][0]["ownerSyntaxId"],
                expected
            );
        }
    }
    let source = &mut input.documents[source_index];
    source.declarations = original;
    let exact_call_id = source.calls[0].id.clone();
    let mut outer = source.calls[0].clone();
    outer.id = "occ:v2:first-stored".into();
    outer.range = f.range;
    source.calls.insert(0, outer);
    let data = project(&input);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/target.rs")["sites"][0]["callId"],
        exact_call_id
    );
}

#[test]
fn references_rust_conventional_directory_and_inline_wildcards_expand() {
    for files in [
        vec![
            ("src/lib.rs", "mod m; use crate::m::*; fn user() { a(); }"),
            ("src/m/mod.rs", "pub fn a() {} pub fn b() {}"),
        ],
        vec![(
            "src/lib.rs",
            "mod m { pub fn a() {} } use crate::m::*; fn user() { a(); }",
        )],
    ] {
        let input = snapshot(&files);
        let data = project_rust_source(&input, 20);
        let target = if files.len() == 1 {
            "src/lib.rs"
        } else {
            "src/m/mod.rs"
        };
        assert_eq!(edge(&data, "production", "src/lib.rs", target)["count"], 1);
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert!(data["unresolved"].as_array().unwrap().is_empty());
    }
}

#[test]
fn references_rust_nested_self_super_and_inline_file_ancestry_are_proved() {
    let input = snapshot(&[
        ("src/lib.rs", "mod outer;"),
        (
            "src/outer.rs",
            "pub fn a() {} mod inner { mod leaf; use self::leaf::*; use super::a; fn user() { b(); } }",
        ),
        ("src/outer/inner/leaf.rs", "pub fn b() {}"),
        ("src/inner/leaf.rs", "pub fn decoy() {}"),
    ]);
    let data = references::project(&input, &["src/outer.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(
        edge(
            &data,
            "production",
            "src/outer.rs",
            "src/outer/inner/leaf.rs"
        )["count"],
        1
    );
    assert_eq!(
        edge(&data, "production", "src/outer.rs", "src/outer.rs")["count"],
        1
    );
    assert!(!has_edge(&data, "src/outer.rs", "src/inner/leaf.rs"));
    assert!(data["unresolved"].as_array().unwrap().is_empty());
}

#[test]
fn references_rust_missing_duplicate_and_ambiguous_module_proof_stay_unknown() {
    for files in [
        vec![
            ("src/lib.rs", "use crate::m::*;"),
            ("src/m.rs", "pub fn a() {}"),
        ],
        vec![
            ("src/lib.rs", "mod m; mod m; use crate::m::*;"),
            ("src/m.rs", "pub fn a() {}"),
        ],
        vec![
            ("src/lib.rs", "mod m; use crate::m::*;"),
            ("src/m.rs", "pub fn a() {}"),
            ("src/m/mod.rs", "pub fn b() {}"),
        ],
    ] {
        let input = snapshot(&files);
        let data = project_rust_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn references_rust_private_methods_and_function_locals_are_not_exports() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; use crate::m::*; fn visible() {}"),
        (
            "src/m.rs",
            "pub fn visible() { fn nested() {} } fn hidden() {} struct Private; impl Private { pub fn method() {} }",
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_rust_explicit_import_and_proved_alias_shadow_only_matching_name() {
    for binding in ["use crate::local::a;", "use crate::local::original as a;"] {
        let source = format!("mod local; mod m; {binding} use crate::m::*; fn f() {{ a(); }}");
        let input = snapshot(&[
            ("src/lib.rs", &source),
            ("src/local.rs", "pub fn a() {} pub fn original() {}"),
            ("src/m.rs", "pub fn a() {}"),
        ]);
        let data = project_rust_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "src/lib.rs", "src/local.rs")["count"],
            1
        );
        assert!(!has_edge(&data, "src/lib.rs", "src/m.rs"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        let site = &edge(&data, "production", "src/lib.rs", "src/local.rs")["sites"][0];
        assert!(site["callId"].is_null());
        assert_eq!(site["relationKind"], "import");
    }
}

#[test]
fn references_rust_unproved_explicit_alias_blocks_fallback_but_underscore_does_not() {
    for (binding, expected_target) in [
        ("use crate::missing::a as a;", false),
        ("use crate::local::a as _;", true),
    ] {
        let source = format!("mod local; mod m; {binding} use crate::m::*;");
        let input = snapshot(&[
            ("src/lib.rs", &source),
            ("src/local.rs", "pub fn a() {}"),
            ("src/m.rs", "pub fn a() {}"),
        ]);
        let data = project_rust_source(&input, 20);
        assert_eq!(
            has_edge(&data, "src/lib.rs", "src/m.rs"),
            expected_target,
            "{data}"
        );
    }
}

#[test]
fn references_rust_shadowing_obeys_lexical_scope_and_constructor_namespace() {
    for (declaration, survives) in [
        ("fn a() {}", false),
        ("struct a {}", true),
        ("struct a;", false),
        ("struct a(u8);", false),
        ("mod sibling { fn a() {} }", true),
        ("fn f() { fn a() {} }", true),
    ] {
        let source = format!("mod m; use crate::m::*; {declaration}");
        let input = snapshot(&[("src/lib.rs", &source), ("src/m.rs", "pub fn a() {}")]);
        let data = project_rust_source(&input, 20);
        assert_eq!(
            has_edge(&data, "src/lib.rs", "src/m.rs"),
            survives,
            "{declaration}: {data}"
        );
        assert_eq!(
            data["counts"]["unresolvedSites"],
            if survives { 0 } else { 1 }
        );
    }
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; fn f() { use crate::m::*; fn a() {} } fn g() { use crate::m::*; a(); }",
        ),
        ("src/m.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/m.rs")["count"],
        1
    );
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

/// The lines of `src/a.rs` whose `m::g` resolved to `src/m.rs`, and the unresolved site count.
fn macro_opacity_lines(body: &str) -> (Vec<u64>, u64) {
    let source = format!("use crate::m;\n{body}");
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod a;"),
        ("src/m.rs", "pub fn g() {}"),
        ("src/a.rs", &source),
    ]);
    let data = references::project(&input, &["src/a.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    let mut lines: Vec<u64> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["source"]["path"] == "src/a.rs" && pair["target"]["path"] == "src/m.rs")
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        .map(|site| site["lines"]["start"].as_u64().unwrap())
        .filter(|&line| line > 1)
        .collect();
    lines.sort_unstable();
    (lines, data["counts"]["unresolvedSites"].as_u64().unwrap())
}

/// #1163: only a macro call makes a block opaque. A `!=` is not one.
#[test]
fn references_rust_block_is_opaque_for_a_macro_call_not_for_a_bang() {
    let (lines, unresolved) = macro_opacity_lines(
        "fn plain() { m::g(); }\n\
         fn nested(x: u8) { if x == 1 { m::g(); } }\n\
         fn negate(x: bool) { let _y = !x; m::g(); }\n\
         fn compare(x: u8) { if x != 1 { return; } m::g(); }\n\
         fn with_macro() { y!(\"x\"); m::g(); }\n",
    );
    assert_eq!(lines, [2, 3, 4, 5]);
    assert_eq!(unresolved, 1);
}

#[test]
fn references_rust_bang_operators_and_literals_keep_their_block_resolvable() {
    let bodies = [
        "!flag; m::g();",
        "if !flag { return; } m::g();",
        "drop(\"a!\"); m::g();",
        "drop('!'); m::g();",
        "while x != 1 { if flag { m::g(); } }",
    ];
    let measured: Vec<_> = bodies
        .iter()
        .map(|body| macro_opacity_lines(&format!("fn f(x: u8, flag: bool) {{ {body} }}\n")))
        .collect();
    assert_eq!(measured, vec![(vec![2], 0); bodies.len()], "{bodies:?}");
}

/// The block inside a `!=` statement has its own scope, as inside `==`: the `m` it binds is
/// not `src/m.rs`, so line 4 does not resolve there.
#[test]
fn references_rust_block_inside_a_bang_statement_has_its_own_scope() {
    let nested = "fn f(x: u8) {\n\
                  if x != 1 { mod m { pub fn g() {} }\n\
                  m::g(); }\n\
                  m::g(); }\n";
    assert_eq!(macro_opacity_lines(nested), (vec![5], 1));
    assert_eq!(
        macro_opacity_lines(&nested.replace("!=", "==")),
        (vec![5], 1)
    );
}

/// The recorded limit: a macro call anywhere in a statement keeps the block unknown, unless
/// every call in it is a standard-library statement macro (#1210).
#[test]
fn references_rust_macro_call_inside_a_statement_keeps_its_block_unknown() {
    let bodies = [
        "y!(\"x\"); m::g();",
        "f(z![1]); m::g();",
        "x.max(y!()); m::g();",
        "if x != 1 { y!(\"x\"); } m::g();",
        "let _v = z![1]; m::g();",
        "let _v = f(y!()); m::g();",
        "m::g(); y!()",
        // One call that is not a statement macro is enough, wherever it stands.
        "f(vec![1], y!()); m::g();",
        "if x != 1 { println!(\"x\"); } else { y!(); } m::g();",
        "include!(\"other.rs\"); m::g();",
        "other::println!(\"x\"); m::g();",
        "let _v = thread_local!(); m::g();",
    ];
    let measured: Vec<_> = bodies
        .iter()
        .map(|body| macro_opacity_lines(&format!("fn f(x: u8) {{ {body} }}\n")))
        .collect();
    let mut expected = vec![(vec![], 1); bodies.len()];
    // The `include!` is also a reach site (#1271), unknown: `other.rs` is not captured.
    expected[9] = (vec![], 2);
    assert_eq!(measured, expected, "{bodies:?}");
    // A `let` already confines a macro call to the nested block that holds it.
    assert_eq!(
        macro_opacity_lines("fn f(x: u8) { let _y = if x == 1 { y!() } else { 0 }; m::g(); }\n"),
        (vec![2], 0)
    );
}

/// The lines of `src/a.rs` whose `m::g` resolved to `src/m.rs`, and the unresolved site
/// count, with `files` beside it in the crate (each declared by `lib`).
fn macro_lines_beside(lib: &str, files: &[(&str, &str)], body: &str) -> (Vec<u64>, u64) {
    let source = format!("use crate::m;\n{body}");
    let lib = format!("mod m; mod a; {lib}");
    let mut all = vec![
        ("src/lib.rs", lib.as_str()),
        ("src/m.rs", "pub fn g() {}"),
        ("src/a.rs", source.as_str()),
    ];
    all.extend_from_slice(files);
    let input = snapshot(&all);
    let data = references::project(&input, &["src/a.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    let mut lines: Vec<u64> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["source"]["path"] == "src/a.rs" && pair["target"]["path"] == "src/m.rs")
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        .map(|site| site["lines"]["start"].as_u64().unwrap())
        .filter(|&line| line > 1)
        .collect();
    lines.sort_unstable();
    (lines, data["counts"]["unresolvedSites"].as_u64().unwrap())
}

/// A literal macro definition, spelled so that this file's own text defines nothing: the
/// catalog reads every Rust file of the checkout it indexes, this one included (#1210).
fn rules_of(name: &str) -> String {
    format!(
        "{}! {name} {{ ($($t:tt)*) => {{}} }}\n",
        concat!("macro_", "rules")
    )
}

/// #1210 (owner ruling 2026-11-18): a call to a standard-library statement macro binds no
/// name, so the scope holding it stays transparent, by its bare name or under `std`, `core`
/// or `alloc`, as a statement or inside one.
#[test]
fn references_rust_standard_library_statement_macros_bind_nothing() {
    let bodies = [
        "println!(\"x\"); m::g();",
        "f(vec![1]); m::g();",
        "let _v = vec![1]; m::g();",
        "if x != 1 { println!(\"x\"); } m::g();",
        "let _s = format!(\"{x}\"); eprintln!(\"{_s}\"); m::g();",
        "assert_eq!(x, 1); debug_assert!(x > 0, \"{}\", x); m::g();",
        "if matches!(x, 1 | 2) { m::g(); }",
        "let _ = write!(out, \"x\"); m::g();",
        "let _s = concat!(\"a\", stringify!(x), file!(), line!()); m::g();",
        "let _e = (env!(\"A\"), option_env!(\"B\"), include_str!(\"a.txt\"), cfg!(test)); m::g();",
        "dbg!(x); m::g(); if x == 0 { unreachable!() } else { todo!() }",
        // A call in another call's arguments is an argument: the outer call is read alone.
        "f(vec![y!()]); m::g();",
        "std::println!(\"x\"); m::g();",
        "::core::assert!(true); m::g();",
        "let _v = alloc::vec![1]; m::g();",
    ];
    let measured: Vec<_> = bodies
        .iter()
        .map(|body| macro_opacity_lines(&format!("fn f(x: u8) {{ {body} }}\n")))
        .collect();
    assert_eq!(measured, vec![(vec![2], 0); bodies.len()], "{bodies:?}");
}

/// #1210: a statement whose calls are all statement macros is read as any other statement:
/// its nested blocks are scopes of their own, so an item a block declares is found there.
#[test]
fn references_rust_statement_macro_statement_keeps_its_nested_blocks() {
    let nested = "fn f(x: u8) {\n\
                  if x == 1 { mod m { pub fn g() {} }\n\
                  m::g(); println!(\"x\"); }\n\
                  m::g(); }\n";
    assert_eq!(macro_opacity_lines(nested), (vec![5], 1));
    // Another macro call keeps the whole statement, nested block included, unknown.
    assert_eq!(
        macro_opacity_lines(&nested.replace("println!", "y!")),
        (vec![], 2)
    );
}

/// #1210: a literal `macro_rules!` of a statement macro's name, in any file of the checkout,
/// could be the macro the bare name calls, so the bare call makes its scope opaque again;
/// the path form `std::name!` still reaches the standard library. The definition is read
/// from the text, in a comment or behind whitespace and comments too.
#[test]
fn references_rust_literal_macro_rules_of_the_name_keeps_the_bare_call_unknown() {
    let body = "fn f() { println!(\"x\"); m::g(); }\n";
    let beside = |defs: &str| macro_lines_beside("mod defs;", &[("src/defs.rs", defs)], body);
    assert_eq!(beside(&rules_of("other")), (vec![2], 0));
    assert_eq!(beside(&rules_of("println")), (vec![], 1));
    assert_eq!(beside(&format!("// {}", rules_of("println"))), (vec![], 1));
    let spaced = format!(
        "{} /* c */ ! // c\n r#println {{ () => {{}} }}\n",
        concat!("macro_", "rules")
    );
    assert_eq!(beside(&spaced), (vec![], 1));
    // Trivia past the scan's bound (#1229's nested-comment shape) could hide any name: every
    // bare name fails, as with an unread file, and the scan stops there.
    let keyword = format!("{} /* ", concat!("macro_", "rules"));
    let nested = format!("/* {}{} */", keyword.repeat(2_000), "*/".repeat(2_000));
    assert_eq!(beside(&nested), (vec![], 1));
    // A name the definition does not take changes nothing; the path form is not read.
    assert_eq!(beside(&rules_of("println_")), (vec![2], 0));
    let path = "fn f() { std::println!(\"x\"); m::g(); }\n";
    assert_eq!(
        macro_lines_beside("mod defs;", &[("src/defs.rs", &rules_of("println"))], path),
        (vec![2], 0)
    );
}

/// #1210: `#[macro_use]` anywhere, or a crate's `decl_macro` feature, could give a bare
/// statement macro name another macro, so every bare call makes its scope opaque again; a
/// path form is still proved by its path.
#[test]
fn references_rust_macro_use_or_decl_macro_keeps_bare_statement_macros_unknown() {
    let bare = "fn f() { vec![1]; m::g(); }\n";
    let path = "fn f() { std::vec![1]; m::g(); }\n";
    for (lib, files) in [
        ("", vec![("src/defs.rs", "#[macro_use]\nmod inner {}\n")]),
        ("", vec![("src/defs.rs", "mod inner { #![macro_use] }\n")]),
        ("", vec![("src/defs.rs", "#![feature(decl_macro)]\n")]),
        // Raw, commented and conditional spellings are `macro_use` too (#1229 review).
        ("", vec![("src/defs.rs", "#[r#macro_use]\nmod inner {}\n")]),
        (
            "",
            vec![("src/defs.rs", "#[macro_use /* note */]\nmod inner {}\n")],
        ),
        (
            "",
            vec![(
                "src/defs.rs",
                "#[cfg_attr(all(), macro_use)]\nmod inner {}\n",
            )],
        ),
        (
            "#[cfg_attr(all(), macro_use)] extern crate foreign;",
            vec![("src/defs.rs", "")],
        ),
    ] {
        let lib = format!("{lib} mod defs;");
        assert_eq!(
            macro_lines_beside(&lib, &files, bare).0,
            Vec::<u64>::new(),
            "{lib} {files:?}"
        );
        assert_eq!(
            macro_lines_beside(&lib, &files, path),
            (vec![2], 0),
            "{lib}"
        );
    }
    // In a string, neither is an attribute.
    let files = [(
        "src/defs.rs",
        "const S: &str = \"#[macro_use] decl_macro\";\n",
    )];
    assert_eq!(macro_lines_beside("mod defs;", &files, bare), (vec![2], 0));
    let files = [("src/defs.rs", "#[doc = \"macro_use\"]\nmod inner {}\n")];
    assert_eq!(macro_lines_beside("mod defs;", &files, bare), (vec![2], 0));
}

/// #1210: a named import of the name, from the call's scope up to its module, binds it to
/// whatever it imports; one in another module, or under another name, does not.
#[test]
fn references_rust_named_import_of_a_statement_macro_name_keeps_the_call_unknown() {
    let rows = [
        (
            "fn f() { use crate::m::y as println; println!(\"x\"); m::g(); }",
            false,
        ),
        (
            "fn f() { { use crate::m::println; } println!(\"x\"); m::g(); }",
            true,
        ),
        (
            "use crate::m::println;\nfn f() { if true { println!(\"x\"); } m::g(); }",
            false,
        ),
        (
            "use crate::m::println as y;\nfn f() { println!(\"x\"); m::g(); }",
            true,
        ),
        (
            "mod inner { use crate::m::println; }\nfn f() { println!(\"x\"); m::g(); }",
            true,
        ),
        // The import binds only its own module's scopes: `inner` calls the standard library.
        (
            "use crate::m::println;\nmod inner { use crate::m; fn f() { println!(\"x\"); m::g(); } }",
            true,
        ),
    ];
    for (body, resolves) in rows {
        let (lines, _) = macro_opacity_lines(&format!("{body}\n"));
        assert_eq!(!lines.is_empty(), resolves, "{body}");
    }
}

/// #1210: a failed proof inside a statement makes the outermost statement's scope opaque, as
/// the statement's macro call did before, along with the call's own scope.
#[test]
fn references_rust_failed_nested_statement_macro_makes_the_outer_scope_opaque() {
    // The innermost block reads `m` through its glob, the middle one from `f`'s block.
    let body = "fn f(x: u8) {\n\
                if x == 1 { if x == 2 { use crate::defs::*; println!(\"x\"); m::g(); } m::g(); }\n\
                m::g(); }\n";
    let beside = |name: &str| {
        let defs = format!("{}pub(crate) use crate::m;\n", rules_of(name));
        macro_lines_beside("mod defs;", &[("src/defs.rs", &defs)], body)
    };
    assert_eq!(beside("other"), (vec![3, 3, 4], 0));
    // Every `m::g`, and the glob import read in the now opaque innermost block.
    assert_eq!(beside("println"), (vec![], 4));
    // The path form fails when `std` is not the standard library there.
    let shadowed =
        "mod std { pub fn h() {} }\nfn f() { if true { std::println!(\"x\"); } m::g(); }\n";
    assert_eq!(macro_opacity_lines(shadowed), (vec![], 1));
}

/// #1210: `thread_local!` declares exactly the statics it spells, as values this catalog
/// does not follow: a path through one stays unknown, where a glob would otherwise answer
/// it, and the module's other paths resolve.
#[test]
fn references_rust_thread_local_binds_exactly_its_statics() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod a; mod n;"),
        ("src/m.rs", "pub fn g() {}"),
        (
            "src/n.rs",
            "pub static COUNTER: u8 = 0;\npub static OTHER: u8 = 0;\npub static INNER: u8 = 0;",
        ),
        (
            "src/a.rs",
            "use crate::m;\nuse crate::n::*;\n\
             thread_local! { #[allow(unused)] pub static COUNTER: std::cell::Cell<&'static str> = \
             const { std::cell::Cell::new(\"x\") }; }\n\
             fn f() { m::g(); let _ = self::COUNTER; let _ = self::OTHER; }\n\
             fn h() { std::thread_local!(static INNER: u8 = 0); let _ = self::INNER; m::g(); }\n",
        ),
    ]);
    let data = references::project(&input, &["src/a.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    let unknown: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["site"]["spelling"].as_str().unwrap())
        .collect();
    assert_eq!(unknown, ["self::COUNTER"], "{data}");
    let mut lines: Vec<u64> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["target"]["path"] == "src/m.rs" || pair["target"]["path"] == "src/n.rs")
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        .map(|site| site["lines"]["start"].as_u64().unwrap())
        .filter(|&line| line > 2)
        .collect();
    lines.sort_unstable();
    // `m::g` and `self::OTHER` in `f`; `self::INNER` (the module's, not the block's static)
    // and `m::g` in `h`.
    assert_eq!(lines, [4, 4, 5, 5], "{data}");
}

/// The four packages whose statement macros #1223 reads, as manifest dependencies.
const MACRO_PACKAGES: &str = "serde_json = '1'\nrusqlite = '0.32'\nanyhow = '1'\ntracing = '0.1'\n";

/// As `macro_lines_beside`, with a manifest of `dependencies` (edition 2021): the lines of
/// `src/a.rs` (after its first line, `use crate::m;`) whose `m::g` resolved, and the
/// unresolved site count. `lib` follows `mod m; mod a;` in the crate root.
fn dependency_macro_lines(
    dependencies: &str,
    lib: &str,
    files: &[(&str, &str)],
    body: &str,
) -> (Vec<u64>, u64) {
    let source = format!("use crate::m;\n{body}");
    let lib = format!("mod m; mod a; {lib}");
    let mut all = vec![
        ("src/lib.rs", lib.as_str()),
        ("src/m.rs", "pub fn g() {}"),
        ("src/a.rs", source.as_str()),
    ];
    all.extend_from_slice(files);
    let input = with_cargo_manifest(
        snapshot(&all),
        &format!("{EDITION_2021}[dependencies]\n{dependencies}"),
    );
    let data = references::project(&input, &["src/a.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    let mut lines: Vec<u64> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["source"]["path"] == "src/a.rs" && pair["target"]["path"] == "src/m.rs")
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        // An import of the module `m` leads to its file too (#1959).
        .filter(|site| site["relationKind"] != "import")
        .map(|site| site["lines"]["start"].as_u64().unwrap())
        .collect();
    lines.sort_unstable();
    (lines, data["counts"]["unresolvedSites"].as_u64().unwrap())
}

/// #1223 (owner ruling 2026-11-19): a call to a dependency's statement macro (serde_json
/// `json!`, rusqlite `params!` and `named_params!`, anyhow `anyhow!`, `bail!` and `ensure!`,
/// tracing `trace!`, `debug!`, `info!`, `warn!` and `error!`) binds no name, so the scope
/// holding it stays transparent: by its bare name through a certain `use package::name;`,
/// or under the package's name, with or without a leading `::`.
#[test]
fn references_rust_dependency_statement_macros_bind_nothing() {
    let bodies = [
        "use serde_json::json;\nfn f(x: u8) { let _v = json!({\"a\": x}); m::g(); }",
        "fn f(x: u8) { let _v = serde_json::json!([x]); m::g(); }",
        "use rusqlite::params;\nfn f(x: u8) { let _p = params![x]; m::g(); }",
        "use rusqlite::{named_params, params};\nfn f() { let _p = (named_params! {\":a\": 1}, params![]); m::g(); }",
        "fn f() { let _p = (rusqlite::named_params! {\":a\": 1}, ::rusqlite::params![2]); m::g(); }",
        "use anyhow::{bail, ensure};\n\
         fn f(x: u8) { ensure!(x > 0, \"x\"); if x == 1 { bail!(\"x\"); } m::g(); }",
        "use anyhow::anyhow;\nfn f() { let _e = anyhow!(\"x\"); m::g(); }",
        "fn f(x: u8) { anyhow::ensure!(x > 0); if x == 1 { ::anyhow::bail!(\"x\"); } m::g(); }",
        "use tracing::{debug, error, info, trace, warn};\n\
         fn f(x: u8) { trace!(x); debug!(\"{x}\"); info!(a = x, \"x\"); warn!(\"x\"); error!(\"x\"); m::g(); }",
        // Native measurement of the first macro's argument does not change the structural
        // references walk of the statement or make the field-syntax argument a call site.
        "fn f() { tracing::info!(\"{}\", m::g()); ::tracing::warn!(x = m::g()); m::g(); }",
        // Mixed with a standard-library statement macro, and inside another call's statement.
        "use anyhow::bail;\nfn f(x: u8) { if x != 1 { println!(\"x\"); bail!(format!(\"x\")); } m::g(); }",
    ];
    for body in bodies {
        let (lines, unresolved) = dependency_macro_lines(MACRO_PACKAGES, "", &[], body);
        assert_eq!((lines.len(), unresolved), (1, 0), "{body}");
    }
}

/// #1223: the path form `package::name!` is proved by the package's manifest dependency, as
/// a known attribute macro's path is; anything else leaves the call opaque, as before.
#[test]
fn references_rust_dependency_statement_macro_path_needs_its_package_proved() {
    let call = "fn f() { anyhow::bail!(\"x\"); m::g(); }";
    let rows = [
        ("proved", MACRO_PACKAGES, call.to_owned(), true),
        (
            "no anyhow dependency",
            "tracing = '0.1'\n",
            call.to_owned(),
            false,
        ),
        (
            "anyhow renamed to another package",
            "anyhow = { package = 'anyhow-fork', version = '1' }\n",
            call.to_owned(),
            false,
        ),
        (
            "a local module named anyhow",
            MACRO_PACKAGES,
            format!("mod anyhow {{}}\n{call}"),
            false,
        ),
        (
            "an import named anyhow",
            MACRO_PACKAGES,
            format!("use crate::m as anyhow;\n{call}"),
            false,
        ),
        // The renamed-dependency limit: only the package's own name is read.
        (
            "a renamed dependency's name",
            "alias = { package = 'anyhow', version = '1' }\n",
            "fn f() { alias::bail!(\"x\"); m::g(); }".to_owned(),
            false,
        ),
        // #1223 review: `r#anyhow` is `anyhow`, so a raw local module or import shadows it.
        (
            "a local raw module named anyhow",
            MACRO_PACKAGES,
            format!("mod r#anyhow {{}}\n{call}"),
            false,
        ),
        (
            "an import named r#anyhow",
            MACRO_PACKAGES,
            format!("use crate::m as r#anyhow;\n{call}"),
            false,
        ),
        (
            "another package's name",
            MACRO_PACKAGES,
            "fn f() { serde_json::bail!(\"x\"); m::g(); }".to_owned(),
            false,
        ),
        (
            "a longer path",
            MACRO_PACKAGES,
            "fn f() { tracing::macros::info!(\"x\"); m::g(); }".to_owned(),
            false,
        ),
    ];
    for (why, dependencies, body, resolves) in rows {
        let (lines, _) = dependency_macro_lines(dependencies, "", &[], &body);
        assert_eq!(!lines.is_empty(), resolves, "{why}");
    }
}

/// #1223: a bare name needs exactly one certain named import `package::name` in the nearest
/// scope, from the call's up to its module, that imports the name, proved to read the
/// package; with none there, the call stays opaque.
#[test]
fn references_rust_dependency_statement_macro_bare_name_needs_its_import() {
    let rows = [
        (
            "imported",
            MACRO_PACKAGES,
            "use tracing::info;\nfn f() { info!(\"x\"); m::g(); }",
            true,
        ),
        (
            "imported in the call's block",
            MACRO_PACKAGES,
            "fn f() { use tracing::info; info!(\"x\"); m::g(); }",
            true,
        ),
        (
            "not imported",
            MACRO_PACKAGES,
            "fn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "imported without the dependency",
            "anyhow = '1'\n",
            "use tracing::info;\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "imported from another package",
            "log = '0.4'\ntracing = '0.1'\n",
            "use log::info;\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "imported through a local re-export",
            MACRO_PACKAGES,
            "use crate::m::info;\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "an uncertain import",
            MACRO_PACKAGES,
            "#[cfg(feature = \"t\")]\nuse tracing::info;\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "a second, certain import of the name",
            "log = '0.4'\nserde_json = '1'\nrusqlite = '0.32'\nanyhow = '1'\ntracing = '0.1'\n",
            "use tracing::info;\nuse log::info;\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "two imports of the name",
            MACRO_PACKAGES,
            "#[cfg(unix)]\nuse tracing::info;\n#[cfg(not(unix))]\nuse tracing::info;\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
        // The nearest scope that imports the name decides.
        (
            "a nearer import from elsewhere",
            MACRO_PACKAGES,
            "use tracing::info;\nfn f() { use crate::m::info; info!(\"x\"); m::g(); }",
            false,
        ),
        (
            "a nearer import from the package",
            MACRO_PACKAGES,
            "use crate::m::info;\nfn f() { use tracing::info; info!(\"x\"); m::g(); }",
            true,
        ),
        // #1223 review: `r#bail` is `bail`, in an alias, a path or a call, and a raw prefix
        // segment is read, not dropped.
        (
            "a nearer raw alias of the name",
            MACRO_PACKAGES,
            "use anyhow::bail;\nfn f() { use crate::defs::replacement as r#bail; bail!(\"x\"); m::g(); }",
            false,
        ),
        (
            "a nearer plain alias of the name",
            MACRO_PACKAGES,
            "use anyhow::bail;\nfn f() { use crate::defs::replacement as bail; bail!(\"x\"); m::g(); }",
            false,
        ),
        (
            "a local re-export under a raw prefix",
            MACRO_PACKAGES,
            "mod r#foo { pub mod anyhow { pub(crate) use crate::defs::exported as bail; } }\n\
             use r#foo::{anyhow::bail};\nfn f() { bail!(\"x\"); m::g(); }",
            false,
        ),
        (
            "raw segments of the package's path",
            MACRO_PACKAGES,
            "use r#anyhow::r#bail;\nfn f() { bail!(\"x\"); m::g(); }",
            true,
        ),
        (
            "a raw call name",
            MACRO_PACKAGES,
            "use anyhow::bail;\nfn f() { r#bail!(\"x\"); m::g(); }",
            true,
        ),
        // A recorded limit: `use anyhow::anyhow;` binds the name `anyhow` in its scope, which
        // the catalog does not know is anyhow's macro alone, so `anyhow` there is not proved
        // the package for the other imports.
        (
            "beside an import of anyhow's anyhow!",
            MACRO_PACKAGES,
            "use anyhow::{anyhow, bail};\nfn f() { bail!(\"x\"); m::g(); }",
            false,
        ),
        (
            "an alias is not the name",
            MACRO_PACKAGES,
            "use tracing::info as note;\nfn f() { note!(\"x\"); m::g(); }",
            false,
        ),
        (
            "the package's name bound locally",
            MACRO_PACKAGES,
            "use tracing::info;\nmod tracing { pub fn info() {} }\nfn f() { info!(\"x\"); m::g(); }",
            false,
        ),
    ];
    for (why, dependencies, body, resolves) in rows {
        let files = [("src/defs.rs", "")];
        let (lines, _) = dependency_macro_lines(dependencies, "mod defs;", &files, body);
        assert_eq!(!lines.is_empty(), resolves, "{why}");
    }
    // The crate root's import is not in `a`'s scopes.
    let (lines, _) = dependency_macro_lines(
        MACRO_PACKAGES,
        "use tracing::info;",
        &[],
        "fn f() { info!(\"x\"); m::g(); }",
    );
    assert!(lines.is_empty(), "{lines:?}");
}

/// #1223: the three literal shadows of #1210 fail a dependency's bare macro name too: a
/// literal `macro_rules!` of the name anywhere, `#[macro_use]` anywhere and a `decl_macro`
/// feature. The path form is still proved by its path.
#[test]
fn references_rust_dependency_statement_macro_literal_shadows_keep_the_bare_call_unknown() {
    let bare = "use anyhow::bail;\nfn f() { bail!(\"x\"); m::g(); }";
    let path = "fn f() { anyhow::bail!(\"x\"); m::g(); }";
    let other = rules_of("other");
    let rules = rules_of("bail");
    for (why, defs, fails) in [
        ("another name", other.as_str(), false),
        ("a literal definition of bail", rules.as_str(), true),
        ("#[macro_use]", "#[macro_use]\nmod inner {}\n", true),
        ("decl_macro", "#![feature(decl_macro)]\n", true),
    ] {
        let files = [("src/defs.rs", defs)];
        let (lines, _) = dependency_macro_lines(MACRO_PACKAGES, "mod defs;", &files, bare);
        assert_eq!(lines.is_empty(), fails, "{why}");
        let (lines, _) = dependency_macro_lines(MACRO_PACKAGES, "mod defs;", &files, path);
        assert!(!lines.is_empty(), "{why}: path form");
    }
}

/// #1223: with no named import of the name in the call's scopes, one glob over an ancestor
/// module whose own import is `package::name` brings in the package's macro; any other
/// source would be an ambiguity error (E0659). A chain of two globs is a recorded limit.
#[test]
fn references_rust_dependency_statement_macro_through_one_glob_over_an_ancestor() {
    let call = "fn f() { bail!(\"x\"); m::g(); }";
    let rows = [
        (
            "super::*",
            "use anyhow::bail;",
            format!("use super::*;\n{call}"),
            true,
        ),
        (
            "crate::*",
            "use anyhow::bail;",
            format!("use crate::*;\n{call}"),
            true,
        ),
        (
            "a glob in the call's block",
            "use anyhow::bail;",
            "fn f() { use super::*; bail!(\"x\"); m::g(); }".to_owned(),
            true,
        ),
        (
            "super::super::* from a child module",
            "use anyhow::bail;",
            "mod t { use crate::m; use super::super::*; fn f() { bail!(\"x\"); m::g(); } }"
                .to_owned(),
            true,
        ),
        (
            "two globs: the recorded limit",
            "use anyhow::bail;",
            "mod t { use crate::m; use super::*; fn f() { bail!(\"x\"); m::g(); } }".to_owned(),
            false,
        ),
        (
            "the ancestor imports another package's",
            "use crate::m::g as bail;",
            format!("use super::*;\n{call}"),
            false,
        ),
        (
            "an uncertain glob",
            "use anyhow::bail;",
            format!("#[cfg(test)]\nuse super::*;\n{call}"),
            false,
        ),
        (
            "an uncertain import in the ancestor",
            "#[cfg(test)] use anyhow::bail;",
            format!("use super::*;\n{call}"),
            false,
        ),
        (
            "a glob over a module that is not an ancestor",
            "mod other { pub use anyhow::bail; }",
            format!("use crate::other::*;\n{call}"),
            false,
        ),
    ];
    for (why, lib, body, resolves) in rows {
        let (lines, _) = dependency_macro_lines(MACRO_PACKAGES, lib, &[], &body);
        assert_eq!(!lines.is_empty(), resolves, "{why}");
    }
}

/// #1223: a dependency's macro is proved through `proves_package`, which reads which scopes
/// are opaque, so it is rechecked after another proof fails. Here `bail!` is held, and
/// proved, before the module-level `thread_local!` fails (a literal `macro_rules!` of its
/// name) and makes module `a` opaque; the recheck then reads `anyhow` past the opaque module
/// as unproved, and `f`'s block turns opaque, so its `m::g` is unknown.
#[test]
fn references_rust_dependency_statement_macro_is_rechecked_after_a_failure() {
    let body = "use anyhow::bail;\nfn f() { bail!(\"x\"); m::g(); }\n\
                thread_local! { static C: u8 = 0; }";
    let other = rules_of("other");
    let shadowed = rules_of("thread_local");
    for (defs, resolves) in [(other.as_str(), true), (shadowed.as_str(), false)] {
        let files = [("src/defs.rs", defs)];
        let (lines, _) = dependency_macro_lines(MACRO_PACKAGES, "mod defs;", &files, body);
        assert_eq!(!lines.is_empty(), resolves, "{defs}");
    }
}

/// #1229 review: comments between `static` and its name, and a raw name, are the same
/// declaration: the static still shadows the glob's, so a path through it stays unknown,
/// while the glob's other names resolve.
#[test]
fn references_rust_thread_local_statics_read_past_comments_and_raw_names() {
    for declaration in [
        "static /* note */ COUNTER: u8 = 0;",
        "static // note\n COUNTER: u8 = 0;",
        "static r#COUNTER: u8 = 0;",
        "static /* a */ // b\n r#COUNTER: u8 = 0;",
    ] {
        let source = format!(
            "use crate::n::*;\nthread_local! {{ {declaration} }}\n\
             fn f() {{ let _ = self::COUNTER; let _ = self::OTHER; }}\n"
        );
        let input = snapshot(&[
            ("src/lib.rs", "mod a; mod n;"),
            (
                "src/n.rs",
                "pub static COUNTER: u8 = 0;\npub static OTHER: u8 = 0;",
            ),
            ("src/a.rs", &source),
        ]);
        let data = references::project(&input, &["src/a.rs".into()], 20, &mut || Ok(()))
            .unwrap()
            .data;
        let unknown: Vec<_> = data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| site["site"]["spelling"].as_str().unwrap())
            .collect();
        assert_eq!(unknown, ["self::COUNTER"], "{declaration}: {data}");
        assert!(
            has_edge(&data, "src/a.rs", "src/n.rs"),
            "{declaration}: {data}"
        );
    }
}

/// The sites of `src/a.rs` (after its first line) that map to `src/kinds.rs`, as spellings,
/// and its other unresolved sites, as (spelling, reason), with `kinds` as `src/kinds.rs`.
fn variant_resolution(kinds: &str, body: &str) -> (Vec<String>, Vec<(String, String)>) {
    let source = format!("use crate::kinds::*;\n{body}");
    let input = snapshot(&[
        ("src/lib.rs", "mod kinds; mod a;"),
        ("src/kinds.rs", kinds),
        ("src/a.rs", &source),
    ]);
    let data = references::project(&input, &["src/a.rs".into()], 50, &mut || Ok(()))
        .unwrap()
        .data;
    let mut mapped: Vec<String> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| {
            pair["source"]["path"] == "src/a.rs" && pair["target"]["path"] == "src/kinds.rs"
        })
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        .filter(|site| site["lines"]["start"].as_u64().unwrap() > 1)
        .map(|site| site["spelling"].as_str().unwrap().to_owned())
        .collect();
    mapped.sort();
    let mut unresolved: Vec<(String, String)> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["site"]["spelling"] != "crate::kinds::*")
        .map(|u| {
            (
                u["site"]["spelling"].as_str().unwrap().to_owned(),
                u["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    unresolved.sort();
    (mapped, unresolved)
}

fn unknown_paths(spellings: &[&str]) -> Vec<(String, String)> {
    spellings
        .iter()
        .map(|s| ((*s).to_owned(), "rust_export_name_set_unknown".to_owned()))
        .collect()
}

/// #1200: `Enum::Variant` maps to the file that declares the enum, whatever the variant's
/// shape, the site's namespace or the path that reaches the enum.
#[test]
fn references_rust_enum_variant_maps_to_its_enum_declaration() {
    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind { Unit, Tuple(u8), Record { x: u8 } }\npub mod inner { pub enum Deep<T> { Leaf(T) } }",
        "use crate::kinds::Kind as K;\n\
         use crate::kinds::Kind::Unit;\n\
         fn f(k: Kind) -> u8 {\n\
         let _ = Kind::Unit; let _ = Kind::Tuple(1); let _ = Kind::Record { x: 1 };\n\
         let _ = K::Unit; let _ = crate::kinds::Kind::Tuple; let _ = inner::Deep::Leaf(1);\n\
         match k { Kind::Unit => 0, Kind::Tuple(x) => x, Kind::Record { x } => x } }",
    );
    assert_eq!(
        mapped,
        [
            "K::Unit",
            "Kind::Record",
            "Kind::Record",
            "Kind::Tuple",
            "Kind::Tuple",
            "Kind::Unit",
            "Kind::Unit",
            "crate::kinds::Kind as K",
            "crate::kinds::Kind::Tuple",
            "crate::kinds::Kind::Unit",
            "inner::Deep::Leaf",
        ]
    );
    assert_eq!(unresolved, []);
}

/// #1200: an enum declared in the site's own file resolves the same way: the variant
/// paths that stayed unknown are now proved, with no edge to the file itself.
#[test]
fn references_rust_same_file_enum_variant_is_proved() {
    let input = snapshot(&[
        ("src/lib.rs", "mod a;"),
        (
            "src/a.rs",
            "enum Local { One, Two(u8) }\nfn f(l: Local) -> u8 { match l { Local::One => 0, Local::Two(x) => x } }",
        ),
    ]);
    let data = references::project(&input, &["src/a.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert!(data["unresolved"].as_array().unwrap().is_empty(), "{data}");
}

/// #1207 review: a braced variant has no value constructor, so a same-named inherent item,
/// here in another file, is what a value path names. Only its type-namespace uses and its
/// import map to the enum; tuple and unit variants keep both namespaces.
#[test]
fn references_rust_braced_enum_variant_binds_only_the_type_namespace() {
    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind { Rec { x: u8 }, Tup(u8), Unit }",
        "use crate::kinds::Kind::Rec;\n\
         impl Kind { #[allow(non_snake_case)] pub fn Rec(x: u8) -> Self { Kind::Tup(x) } }\n\
         fn f() { let _ = Kind::Rec(1); let _ = Kind::Rec { x: 1 }; let _ = Kind::Unit; }",
    );
    assert_eq!(
        mapped,
        [
            "Kind::Rec",
            "Kind::Tup",
            "Kind::Unit",
            "crate::kinds::Kind::Rec"
        ]
    );
    assert_eq!(
        unresolved,
        [("Kind::Rec".to_owned(), "rust_name_unproved".to_owned())]
    );
}

/// #1200 guards: only a variant the enum's body certainly spells resolves. A variant under
/// `cfg` or `cfg_attr`, a path through a type alias or `Self`, an enum under an attribute
/// macro, an inherent or trait item and a glob over an enum stay unknown.
#[test]
fn references_rust_enum_variant_guards_keep_uncertain_members_unknown() {
    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind { #[cfg(unix)] Gated, #[cfg_attr(unix, cfg(unix))] Attr, #[doc = \"x\"] Plain }",
        "fn f() { let _ = Kind::Gated; let _ = Kind::Attr; let _ = Kind::Plain; }",
    );
    assert_eq!(mapped, ["Kind::Plain"]);
    assert_eq!(unresolved, unknown_paths(&["Kind::Attr", "Kind::Gated"]));

    // #1207 review: a conditional is read from the parsed attribute's path, so a comment
    // inside it or a raw identifier does not hide it, for `cfg` and `cfg_attr` alike; an
    // attribute that is not a known inert one is refused. Inert helpers, raw or not, keep
    // their variant.
    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind {\n\
         #[cfg /* x */ (any())] Commented,\n\
         #[r#cfg(any())] Raw,\n\
         #[cfg_attr /* x */ (any(), cfg(any()))] AttrCommented,\n\
         #[r#cfg_attr(any(), cfg(any()))] AttrRaw,\n\
         #[core::prelude::v1::cfg(any())] Pathed,\n\
         #[unknown] Unread,\n\
         #[serde(rename = \"h\")] #[r#allow(dead_code)] #[default] Helper }",
        "fn f() { let _ = Kind::Commented; let _ = Kind::Raw; let _ = Kind::AttrCommented;\n\
         let _ = Kind::AttrRaw; let _ = Kind::Pathed; let _ = Kind::Unread; let _ = Kind::Helper; }",
    );
    assert_eq!(mapped, ["Kind::Helper"]);
    assert_eq!(
        unresolved,
        unknown_paths(&[
            "Kind::AttrCommented",
            "Kind::AttrRaw",
            "Kind::Commented",
            "Kind::Pathed",
            "Kind::Raw",
            "Kind::Unread",
        ])
    );

    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind { A }\npub type Alias = Kind;",
        "fn f() { let _ = Alias::A; }",
    );
    assert_eq!(mapped, Vec::<String>::new());
    assert_eq!(unresolved, unknown_paths(&["Alias::A"]));

    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind { A }",
        "impl Kind { pub fn make() -> Self { Self::A } }",
    );
    assert_eq!(mapped, Vec::<String>::new());
    assert_eq!(unresolved, unknown_paths(&["Self::A"]));

    // The attribute could be a macro that rewrites the enum: `Kind` itself is unknown.
    let (mapped, unresolved) = variant_resolution(
        "#[rewrite] pub enum Kind { A }",
        "fn f() { let _ = Kind::A; }",
    );
    assert_eq!(mapped, Vec::<String>::new());
    assert_eq!(unresolved, unknown_paths(&["Kind::A"]));

    let (mapped, unresolved) = variant_resolution(
        "pub enum Kind { A }\nimpl Kind { pub fn new() -> Self { Kind::A } }\npub trait Make { fn make(); }",
        "fn f() { let _ = Kind::new(); Make::make(); }",
    );
    assert_eq!(mapped, Vec::<String>::new());
    assert_eq!(unresolved, unknown_paths(&["Kind::new", "Make::make"]));

    let (_, unresolved) = variant_resolution(
        "pub enum Kind { A }",
        "use crate::kinds::Kind::*;\nfn f() { let _ = A; }",
    );
    assert!(
        unresolved.contains(&(
            "crate::kinds::Kind::*".to_owned(),
            "rust_export_name_set_unknown".to_owned()
        )),
        "{unresolved:?}"
    );
}

/// A crate of restricted items for #1209: `src/outer/inner.rs` declares them, and every
/// other file looks them up from inside or outside their scopes.
fn restricted_crate() -> Snapshot {
    snapshot(&[
        (
            "src/lib.rs",
            "mod outer; mod other;\nfn root() { outer::inner::lifted(); }",
        ),
        (
            "src/outer.rs",
            "pub mod inner; mod sibling;\nfn top() { inner::lifted(); inner::scoped(); inner::bounded(); }",
        ),
        (
            "src/outer/inner.rs",
            "pub(super) fn lifted() {}\n\
             pub(in crate::outer) fn scoped() {}\n\
             pub(in super) fn bounded() {}\n\
             pub(self) fn own() {}\n\
             pub(in crate::outer::inner) fn narrow() {}\n\
             pub(in crate::other) fn elsewhere() {}\n\
             pub(in outer) fn bare() {}\n\
             pub(/* x */ super) fn commented() {}\n\
             pub(super) enum Value { Str(u8), Num }\n\
             fn here(v: Value) -> u8 { own(); narrow(); match v { Value::Str(x) => x, Value::Num => 0 } }\n\
             mod nested { fn deep() { super::lifted(); super::own(); super::narrow(); } }",
        ),
        (
            "src/outer/sibling.rs",
            "use super::inner::Value;\n\
             fn f() { super::inner::lifted(); crate::outer::inner::scoped(); let _ = Value::Num; }\n\
             fn g() { super::inner::narrow(); super::inner::bare(); super::inner::commented(); }",
        ),
        (
            "src/other.rs",
            "fn h() { crate::outer::inner::scoped(); crate::outer::inner::own(); crate::outer::inner::elsewhere(); }",
        ),
    ])
}

/// The sites of `source` that map to `target`, as spellings, and the unresolved sites of
/// `source`, as (spelling, reason). The path inside a `pub(in ..)` is a site of its own,
/// which #1209 does not change, so the paths `restricted_crate` writes there are left out.
fn sites_of(input: &Snapshot, source: &str, target: &str) -> (Vec<String>, Vec<(String, String)>) {
    let data = references::project(input, &[source.into()], 50, &mut || Ok(()))
        .unwrap()
        .data;
    let mut mapped: Vec<String> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["source"]["path"] == source && pair["target"]["path"] == target)
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        .map(|site| site["spelling"].as_str().unwrap().to_owned())
        .collect();
    mapped.sort();
    let mut unresolved: Vec<(String, String)> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["site"]["spelling"].as_str().unwrap().to_owned(),
                u["reason"].as_str().unwrap().to_owned(),
            )
        })
        .filter(|(spelling, _)| {
            !["crate::outer", "crate::outer::inner", "crate::other"].contains(&spelling.as_str())
        })
        .collect();
    unresolved.sort();
    (mapped, unresolved)
}

/// The unresolved sites a restricted item's lookup leaves: a name whose bucket is unknown.
fn ambiguous(spellings: &[&str]) -> Vec<(String, String)> {
    spellings
        .iter()
        .map(|s| ((*s).to_owned(), "rust_name_ambiguous".to_owned()))
        .collect()
}

/// #1209: a `pub(super)`, `pub(in path)` or `pub(self)` item looked up from a site inside
/// the module its visibility names is certain: from its own module, from a child module,
/// from the parent its `super` or path names and from a sibling under that parent, by an
/// inline path, an import or an enum variant path.
#[test]
fn references_rust_restricted_item_inside_its_scope_is_certain() {
    let input = restricted_crate();
    let (_, unresolved) = sites_of(&input, "src/outer/inner.rs", "src/outer/inner.rs");
    assert_eq!(unresolved, []);
    let (mapped, unresolved) = sites_of(&input, "src/outer.rs", "src/outer/inner.rs");
    assert_eq!(mapped, ["inner::bounded", "inner::lifted", "inner::scoped"]);
    assert_eq!(unresolved, []);
    let (mapped, unresolved) = sites_of(&input, "src/outer/sibling.rs", "src/outer/inner.rs");
    assert_eq!(
        mapped,
        [
            "Value::Num",
            "crate::outer::inner::scoped",
            "super::inner::Value",
            "super::inner::lifted",
        ]
    );
    assert_eq!(
        unresolved,
        ambiguous(&[
            "super::inner::bare",
            "super::inner::commented",
            "super::inner::narrow",
        ])
    );
}

/// #1209 guards: a restricted item stays unknown at a site outside the module its
/// visibility names, when that path names no ancestor of the item's module, and when the
/// visibility is not read (a path without `crate`, `self` or `super`, or a comment in it).
#[test]
fn references_rust_restricted_item_outside_its_scope_stays_unknown() {
    let input = restricted_crate();
    let (mapped, unresolved) = sites_of(&input, "src/lib.rs", "src/outer/inner.rs");
    assert_eq!(mapped, Vec::<String>::new());
    assert_eq!(unresolved, ambiguous(&["outer::inner::lifted"]));
    let (mapped, unresolved) = sites_of(&input, "src/other.rs", "src/outer/inner.rs");
    assert_eq!(mapped, Vec::<String>::new());
    assert_eq!(
        unresolved,
        ambiguous(&[
            "crate::outer::inner::elsewhere",
            "crate::outer::inner::own",
            "crate::outer::inner::scoped",
        ])
    );
}

#[test]
fn references_rust_named_module_export_uses_declaration_owner_not_members() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; use crate::m::*; fn user() { let _ = child; }",
        ),
        ("src/m.rs", "pub mod child;"),
        ("src/m/child.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/m.rs")["count"],
        1
    );
    assert!(!has_edge(&data, "src/lib.rs", "src/m/child.rs"));
}

#[test]
fn references_rust_named_and_renamed_public_forwarding_keep_final_owner() {
    for forwarding in [
        "pub use crate::origin::a;",
        "pub use crate::origin::a as renamed;",
    ] {
        let input = snapshot(&[
            (
                "src/lib.rs",
                "mod origin; mod facade; use crate::facade::*; fn user() { a(); renamed(); }",
            ),
            ("src/facade.rs", forwarding),
            ("src/origin.rs", "pub fn a() {}"),
        ]);
        let data = project_rust_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "src/lib.rs", "src/origin.rs")["count"],
            1
        );
        assert!(!has_edge(&data, "src/lib.rs", "src/facade.rs"));
        assert_eq!(
            module_paths(&data),
            ["src/facade.rs", "src/lib.rs", "src/origin.rs"]
        );
        assert!(data["unresolved"].as_array().unwrap().is_empty());
    }
}

#[test]
fn references_rust_forwarding_depth_four_resolves_but_fifth_edge_is_unknown() {
    for (last_forward, resolves) in [("pub fn a() {}", true), ("pub use crate::e::*;", false)] {
        let input = snapshot(&[
            (
                "src/lib.rs",
                "mod a; mod b; mod c; mod d; mod e; use crate::a::*;",
            ),
            ("src/a.rs", "pub use crate::b::*;"),
            ("src/b.rs", "pub use crate::c::*;"),
            ("src/c.rs", "pub use crate::d::*;"),
            ("src/d.rs", last_forward),
            ("src/e.rs", "pub fn a() {}"),
        ]);
        let data = project_rust_source(&input, 20);
        assert_eq!(
            has_edge(&data, "src/lib.rs", "src/d.rs"),
            resolves,
            "{data}"
        );
        assert!(!has_edge(&data, "src/lib.rs", "src/e.rs"));
        assert_eq!(
            data["counts"]["unresolvedSites"],
            if resolves { 0 } else { 1 }
        );
        if resolves {
            assert_eq!(
                module_paths(&data),
                ["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/lib.rs"]
            );
        }
    }
}

#[test]
fn references_rust_cycle_keeps_independent_direct_export_and_residual_unknown() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod a; mod b; use crate::a::*; fn user() { good(); }",
        ),
        ("src/a.rs", "pub fn good() {} pub use crate::b::*;"),
        ("src/b.rs", "pub use crate::a::*;"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/a.rs")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
}

#[test]
fn references_rust_diamond_deduplicates_original_identity_not_spelling() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod facade; mod left; mod right; mod origin; use crate::facade::*; fn user() { a(); }",
        ),
        (
            "src/facade.rs",
            "pub use crate::left::*; pub use crate::right::*;",
        ),
        ("src/left.rs", "pub use crate::origin::a;"),
        ("src/right.rs", "pub use crate::origin::a;"),
        ("src/origin.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/origin.rs")["count"],
        1
    );
    assert!(data["unresolved"].as_array().unwrap().is_empty());
    assert_eq!(
        module_paths(&data),
        [
            "src/facade.rs",
            "src/left.rs",
            "src/lib.rs",
            "src/origin.rs",
            "src/right.rs"
        ]
    );
}

#[test]
fn references_rust_filtered_catalog_retains_distinct_wildcard_collision() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod facade; mod left; mod right; use crate::facade::*;",
        ),
        (
            "src/facade.rs",
            "pub use crate::left::*; pub use crate::right::*;",
        ),
        ("src/left.rs", "pub fn a() {}"),
        ("src/right.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["scannedDocuments"], 1);
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
}

#[test]
fn references_rust_conditional_known_name_keeps_other_positive_and_stored_role() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; use crate::m::*; fn user() { good(); bad(); } \
             #[cfg(test)] mod tests { use crate::m::*; fn user() { good(); bad(); } }",
        ),
        (
            "src/m.rs",
            "pub fn good() {} #[cfg(feature = \"optional\")] pub fn bad() {}",
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/m.rs")["count"],
        1
    );
    assert_eq!(edge(&data, "tests", "src/lib.rs", "src/m.rs")["count"], 1);
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 2);
    let roles: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unknown| unknown["site"]["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["production", "test"]);
}

#[test]
fn references_rust_opaque_exports_block_wildcard_uniqueness_not_explicit_names() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; mod opaque; mod facade; use crate::facade::*; fn user() { good(); }",
        ),
        ("src/m.rs", "pub fn good() {}"),
        ("src/opaque.rs", "make_items!();"),
        (
            "src/facade.rs",
            "pub use crate::m::good; pub use crate::opaque::*;",
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/m.rs")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);

    let blocked = snapshot(&[
        (
            "src/lib.rs",
            "mod m; mod opaque; use crate::m::*; use crate::opaque::*; fn user() { good(); }",
        ),
        ("src/m.rs", "pub fn good() {}"),
        ("src/opaque.rs", "make_items!();"),
    ]);
    let data = project_rust_source(&blocked, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["unresolvedSites"], 2);
}

#[test]
fn references_rust_fanout_counts_once_per_site_and_once_per_final_owner() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod facade; mod left; mod right; use crate::facade::*; fn user() { a(); b(); c(); conditional(); }",
        ),
        (
            "src/facade.rs",
            "pub use crate::left::*; pub use crate::right::*; #[cfg(test)] pub fn conditional() {}",
        ),
        ("src/left.rs", "pub fn a() {} pub fn b() {}"),
        ("src/right.rs", "pub fn c() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 2);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/left.rs")["count"],
        1
    );
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/right.rs")["count"],
        1
    );
    assert!(!has_edge(&data, "src/lib.rs", "src/facade.rs"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    let counts: u64 = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| pair["count"].as_u64().unwrap())
        .sum();
    assert_eq!(counts, 2);
}

#[test]
fn references_rust_empty_and_fully_shadowed_expansions_have_distinct_coverage() {
    let mut reasons = Vec::new();
    for (source, target) in [
        ("mod m; use crate::m::*;", "fn private() {}"),
        ("mod m; use crate::m::*; fn a() {}", "pub fn a() {}"),
    ] {
        let input = snapshot(&[("src/lib.rs", source), ("src/m.rs", target)]);
        let data = project_rust_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
        reasons.push(data["unresolved"][0]["reason"].as_str().unwrap().to_owned());
    }
    assert_ne!(reasons[0], reasons[1]);
}

#[test]
fn references_rust_clipped_samples_keep_proof_closure_ranges_and_exact_counts() {
    let source = "mod first; mod second; mod origin; fn f() { use crate::first::*; a(); } fn g() { use crate::second::*; a(); }";
    let input = snapshot(&[
        ("src/lib.rs", source),
        ("src/first.rs", "pub use crate::origin::a;"),
        ("src/second.rs", "pub use crate::origin::a;"),
        ("src/origin.rs", "pub fn a() {}"),
        ("src/unrelated.rs", "pub fn unused() {}"),
    ]);
    let data = project_rust_source(&input, 1);
    let pair = edge(&data, "production", "src/lib.rs", "src/origin.rs");
    assert_eq!(pair["count"], 2);
    assert_eq!(pair["omittedSites"], 1);
    assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(
        module_paths(&data),
        [
            "src/first.rs",
            "src/lib.rs",
            "src/origin.rs",
            "src/second.rs"
        ]
    );
    let site = &pair["sites"][0];
    let start = site["range"]["start"].as_u64().unwrap() as usize;
    let end = site["range"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&source[start..end], site["spelling"].as_str().unwrap());
    assert!(site["callId"].is_null());
    let owner = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/lib.rs")
        .unwrap()
        .declarations
        .iter()
        .find(|declaration| declaration.name.as_deref() == Some("f"))
        .unwrap();
    assert_eq!(site["ownerSyntaxId"], owner.syntax_id);
    assert_eq!(site["role"], "production");
    assert_eq!(project_rust_source(&input, 20)["modules"], data["modules"]);
    for module in data["modules"].as_array().unwrap() {
        let document = input
            .documents
            .iter()
            .find(|document| document.key.path == module["identity"]["path"].as_str().unwrap())
            .unwrap();
        let native = document
            .declarations
            .iter()
            .find(|declaration| declaration.kind == "module" && declaration.ancestors.is_empty())
            .unwrap();
        assert_eq!(module["identity"]["sid"], native.syntax_id);
        assert_eq!(module["revisionId"], *native.revision_id);
        assert_eq!(module["provenanceId"], *native.provenance_id);
        assert_eq!(module["contentHash"], document.file.hash);
    }
}

#[test]
fn references_rust_expansion_order_is_stable_across_document_and_declaration_order() {
    let mut input = snapshot(&[
        (
            "src/lib.rs",
            "mod facade; mod left; mod right; use crate::facade::*;",
        ),
        (
            "src/facade.rs",
            "pub use crate::right::*; pub use crate::left::*;",
        ),
        ("src/left.rs", "pub fn a() {}"),
        ("src/right.rs", "pub fn b() {} #[cfg(test)] pub fn c() {}"),
    ]);
    let expected = project_rust_source(&input, 1);
    input.documents.reverse();
    for doc in &mut input.documents {
        doc.declarations.reverse();
    }
    assert_eq!(project_rust_source(&input, 1), expected);
    assert_eq!(project_rust_source(&input, 1), expected);
}

#[test]
fn references_rust_competing_consumer_wildcards_do_not_select_by_source_order() {
    for imports in [
        "use crate::left::*; use crate::right::*;",
        "use crate::right::*; use crate::left::*;",
    ] {
        let source = format!("mod left; mod right; {imports}");
        let input = snapshot(&[
            ("src/lib.rs", &source),
            ("src/left.rs", "pub fn a() {}"),
            ("src/right.rs", "pub fn a() {}"),
        ]);
        let data = project_rust_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 2);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn references_rust_restricted_visibility_is_not_promoted_outside_its_scope() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; use crate::m::inner::*; fn user() { good(); restricted(); private(); }",
        ),
        ("src/m.rs", "pub mod inner;"),
        (
            "src/m/inner.rs",
            "pub fn good() {} pub(in crate::m) fn restricted() {} fn private() {}",
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/m/inner.rs")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_rust_conditional_module_edge_does_not_certify_unconditional_export() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "#[cfg(feature = \"optional\")] mod m; use crate::m::*;",
        ),
        ("src/m.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_rust_shared_file_with_unproved_crate_membership_stays_unknown() {
    let input = snapshot(&[
        ("src/lib.rs", "mod shared;"),
        ("src/main.rs", "mod shared; fn main() {}"),
        ("src/shared.rs", "mod child; use crate::shared::child::*;"),
        ("src/shared/child.rs", "pub fn a() {}"),
    ]);
    let data = references::project(&input, &["src/shared.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_rust_external_wildcard_does_not_erase_proved_local_name_or_bind_bare_call() {
    let source = "mod local; use crate::local::*; use dep::*; fn f() { local_name(); }";
    let mut input = snapshot(&[
        ("src/lib.rs", source),
        ("src/local.rs", "pub fn local_name() {}"),
    ]);
    let source_set_id = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/lib.rs")
        .unwrap()
        .key
        .source_set_id
        .clone();
    let manifest = b"[package]\nname = 'fixture'\nversion = '0.1.0'\n[dependencies]\ndep = '1'\n";
    input.manifests.push(references::external::ManifestInput {
        source_set_id,
        native_revision_id: "selected-native-revision".into(),
        dependency_hash: "captured-dependencies".into(),
        path: "Cargo.toml".into(),
        content_hash: Some(hex::encode(Sha256::digest(manifest))),
        bytes: Some(manifest.to_vec()),
    });
    let data = project_rust_source(&input, 20);
    let local = edge(&data, "production", "src/lib.rs", "src/local.rs");
    assert_eq!(local["count"], 1);
    assert_eq!(local["sites"][0]["relationKind"], "import");
    assert!(local["sites"][0]["callId"].is_null());
    let package = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair["target"]["kind"] == "externalPackage")
        .unwrap();
    assert_eq!(package["count"], 1);
    assert_eq!(package["target"]["package"], "dep");
    assert_eq!(package["target"]["standardLibrary"], false);
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["production"].as_array().unwrap().len(), 2);
    assert_eq!(data["externalPackages"].as_array().unwrap().len(), 1);
    assert_eq!(module_paths(&data), ["src/lib.rs", "src/local.rs"]);
    assert!(
        data["production"].as_array().unwrap().iter().all(|pair| {
            pair["sites"]
                .as_array()
                .unwrap()
                .iter()
                .all(|site| site["relationKind"] == "import")
        }),
        "the bare call is not a new structural site or semantic call binding"
    );
}

#[test]
fn references_rust_opaque_binding_in_importing_scope_blocks_wildcard_fallback() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; make_bindings!(); use crate::m::*;"),
        ("src/m.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
}

#[test]
fn references_rust_test_only_inline_export_cannot_prove_production_availability() {
    let input = snapshot(&[(
        "src/lib.rs",
        "mod m { #[test] pub fn a() {} } use crate::m::*;",
    )]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"][0]["site"]["role"], "production");
}

#[test]
fn references_rust_forwarded_module_alias_keeps_final_owner_and_intermediate_proof() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod alias; mod bridge; use crate::alias::renamed::*; fn user() { a(); }",
        ),
        ("src/alias.rs", "pub use crate::bridge::m as renamed;"),
        ("src/bridge.rs", "pub mod m;"),
        ("src/bridge/m.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/bridge/m.rs")["count"],
        1
    );
    assert!(!has_edge(&data, "src/lib.rs", "src/alias.rs"));
    assert!(!has_edge(&data, "src/lib.rs", "src/bridge.rs"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(
        module_paths(&data),
        [
            "src/alias.rs",
            "src/bridge.rs",
            "src/bridge/m.rs",
            "src/lib.rs"
        ]
    );
}

#[test]
fn references_rust_file_module_super_uses_lexical_parent_not_file_itself() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod n;"),
        ("src/m.rs", "use super::n::*; fn user() { a(); }"),
        ("src/n.rs", "pub fn a() {}"),
        ("src/m/n.rs", "pub fn decoy() {}"),
    ]);
    let data = references::project(&input, &["src/m.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(
        edge(&data, "production", "src/m.rs", "src/n.rs")["count"],
        1
    );
    assert!(!has_edge(&data, "src/m.rs", "src/m/n.rs"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_rust_inner_cfg_applies_to_whole_module_export_scope() {
    for files in [
        vec![
            ("src/lib.rs", "mod m; use crate::m::*;"),
            (
                "src/m.rs",
                r##"#![cfg(feature = "x")] pub fn a() {} pub fn b() {}"##,
            ),
        ],
        vec![(
            "src/lib.rs",
            r##"mod m { #![cfg(feature = "x")] pub fn a() {} pub fn b() {} } use crate::m::*;"##,
        )],
    ] {
        let input = snapshot(&files);
        let data = project_rust_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert!(data["tests"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
        assert_eq!(data["unresolved"][0]["site"]["role"], "production");
    }
}

#[test]
fn references_rust_inner_cfg_prevents_explicit_later_item_availability() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; use crate::m::b; fn f() { crate::m::b(); }",
        ),
        (
            "src/m.rs",
            r##"#![cfg(feature = "x")] pub fn a() {} pub fn b() {}"##,
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 2);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 2);
    assert!(
        data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .all(|unknown| { unknown["site"]["role"] == "production" })
    );
}

#[test]
fn references_rust_qualified_type_context_keeps_only_type_namespace_owner() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod types; mod values; mod x; fn f(_: crate::x::A) {}",
        ),
        ("src/types.rs", "pub type A = u8;"),
        ("src/values.rs", "pub fn A() {}"),
        (
            "src/x.rs",
            "pub use crate::types::A; pub use crate::values::A;",
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/types.rs")["count"],
        1
    );
    assert!(!has_edge(&data, "src/lib.rs", "src/values.rs"));
    assert!(!has_edge(&data, "src/lib.rs", "src/x.rs"));
    assert_eq!(data["counts"]["scannedDocuments"], 1);
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_rust_generic_type_binder_blocks_same_spelled_module_path() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod T; trait Tr { fn a(); } fn f<T: Tr>() { T::a(); }",
        ),
        ("src/T.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(!has_edge(&data, "src/lib.rs", "src/T.rs"));
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
    assert_eq!(data["unresolved"][0]["site"]["spelling"], "T::a");
    assert_eq!(data["unresolved"][0]["site"]["role"], "production");
}

#[test]
fn references_rust_unqualified_module_lookup_stops_at_inline_module_boundary() {
    let input = snapshot(&[("src/lib.rs", "mod m { pub fn a() {} } mod n { use m::a; }")]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
    assert_eq!(data["unresolved"][0]["site"]["spelling"], "m::a");
    assert_eq!(data["unresolved"][0]["site"]["role"], "production");
}

#[test]
fn references_rust_private_local_binding_shadows_public_star_forwarding() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod n; use crate::n::*;"),
        ("src/m.rs", "pub fn a() {}"),
        ("src/n.rs", "fn a() {} pub use crate::m::*;"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert!(!has_edge(&data, "src/lib.rs", "src/m.rs"));
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
}

#[test]
fn references_rust_wildcard_imported_local_std_module_precedes_standard_library() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod local; use crate::local::*; use std::Item;",
        ),
        ("src/local.rs", "pub mod std { pub struct Item; }"),
    ]);
    let data = project_rust_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/local.rs")["count"],
        2
    );
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
}

#[test]
fn references_rust_absolute_globs_respect_the_edition_root() {
    for (edition, source, external_core) in [
        (
            PACKAGE,
            concat!(
                "mod alloc { pub mod core { pub fn item() {} } } ",
                "mod child { use ::alloc::*; fn f() { core::item(); } }",
            ),
            false,
        ),
        (
            PACKAGE,
            // The outer glob starts at the crate root in edition 2015, where `s`
            // names the local module rather than the child's absolute alias.
            concat!(
                "mod s { pub mod core { pub fn item() {} } } ",
                "mod child { use ::std as s; use s::*; fn f() { core::item(); } }",
            ),
            false,
        ),
        (
            PACKAGE,
            // The same root reading applies inside a lexical block in the root module.
            concat!(
                "mod s { pub mod core { pub fn local_only() {} } } ",
                "pub fn run() { use ::std as s; use s::*; core::local_only(); }",
            ),
            false,
        ),
        (
            EDITION_2021,
            "mod child { mod std {} use ::std::*; fn f() { core::item(); } }",
            true,
        ),
        (
            EDITION_2021,
            "mod child { mod std {} use ::std as s; use s::*; fn f() { core::item(); } }",
            true,
        ),
    ] {
        let input = with_cargo_manifest(snapshot(&[("src/lib.rs", source)]), edition);
        let data = project_rust_source(&input, 20);
        let core_edge = data["production"].as_array().unwrap().iter().any(|edge| {
            edge["target"]["kind"] == "externalPackage" && edge["target"]["package"] == "core"
        });
        assert_eq!(core_edge, external_core, "{edition}: {source}\n{data}");
    }
}

#[test]
fn references_rust_absolute_imports_never_fall_back_to_local_modules() {
    for (edition, import, local) in [
        (EDITION_2021, "use std::fs;", true),
        (EDITION_2021, "use ::std::fs;", false),
        (PACKAGE, "use ::std::fs;", false),
        (EDITION_2021, "use std as s;", true),
        (EDITION_2021, "use ::std as s;", false),
        (PACKAGE, "use ::std as s;", false),
        (EDITION_2021, "use ::{std::fs};", false),
        (PACKAGE, "use ::{std::fs};", false),
        (EDITION_2021, "use ::{std as s};", false),
        (PACKAGE, "use ::{std as s};", false),
    ] {
        let site = if import.contains(" as ") {
            "s::fs::read()"
        } else {
            "fs::read()"
        };
        let source = format!("mod std; {import} fn f() {{ {site}; }}");
        let input = with_cargo_manifest(
            snapshot(&[
                ("src/lib.rs", &source),
                ("src/std.rs", "pub mod fs { pub fn read() {} }"),
            ]),
            edition,
        );
        let data = project_rust_source(&input, 20);
        assert_eq!(
            has_edge(&data, "src/lib.rs", "src/std.rs"),
            local,
            "{edition}: {source}\n{data}"
        );
    }
}

#[test]
fn references_rust_extern_crate_alias_blocks_standard_library_spelling_fallback() {
    let input = snapshot(&[("src/lib.rs", "extern crate serde as std; use std::Item;")]);
    let data = project_rust_source(&input, 20);
    assert!(!data["production"].as_array().unwrap().iter().any(|pair| {
        pair["target"]["kind"] == "externalPackage" && pair["target"]["standardLibrary"] == true
    }));
    assert!(
        !data["externalPackages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|package| { package["identity"]["standardLibrary"] == true })
    );
    assert!(
        data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|unknown| { unknown["site"]["spelling"] == "std::Item" })
    );
}

#[test]
fn references_rust_follow_depth_is_consumed_across_multiple_module_alias_segments() {
    for (path, middle, resolves) in [
        ("crate::A::B::C::*", "pub fn good() {}", true),
        ("crate::A::B::C::D::*", "pub use crate::d as D;", false),
    ] {
        let consumer = format!("use {path}; fn user() {{ good(); }}");
        let input = snapshot(&[
            (
                "src/lib.rs",
                "pub mod a; pub mod b; pub mod c; pub mod d; mod consumer; pub use crate::a as A;",
            ),
            ("src/a.rs", "pub use crate::b as B;"),
            ("src/b.rs", "pub use crate::c as C;"),
            ("src/c.rs", middle),
            ("src/d.rs", "pub fn good() {}"),
            ("src/consumer.rs", &consumer),
        ]);
        let data = references::project(&input, &["src/consumer.rs".into()], 20, &mut || Ok(()))
            .unwrap()
            .data;
        assert_eq!(
            has_edge(&data, "src/consumer.rs", "src/c.rs"),
            resolves,
            "{data}"
        );
        assert!(!has_edge(&data, "src/consumer.rs", "src/d.rs"));
        assert_eq!(data["counts"]["mappedSites"], if resolves { 1 } else { 0 });
        assert_eq!(
            data["counts"]["unresolvedSites"],
            if resolves { 0 } else { 1 }
        );
        if resolves {
            assert_eq!(
                module_paths(&data),
                [
                    "src/a.rs",
                    "src/b.rs",
                    "src/c.rs",
                    "src/consumer.rs",
                    "src/lib.rs"
                ]
            );
        }
    }
}

#[test]
fn references_rust_unsupported_attribute_item_cannot_prove_explicit_availability() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod m; use crate::m::a; fn f() { crate::m::a(); }",
        ),
        ("src/m.rs", "#[custom_attr] pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 2);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 2);
}

/// Whether `use crate::n::*;` in `src/m.rs` resolves to `src/n.rs` when `src/m.rs` is
/// `source`. The glob is the only binding of the `g` that `src/m.rs` spells, so an attribute
/// that makes the module opaque (it could be a macro that binds `g`) leaves it ambiguous.
fn resolves_past_attribute(source: &str) -> bool {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod n;"),
        ("src/m.rs", source),
        ("src/n.rs", "pub fn g() {}"),
    ]);
    let data = references::project(&input, &["src/m.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    let unknown: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["site"]["spelling"].as_str().unwrap())
        .collect();
    assert!(unknown.is_empty() || unknown == ["crate::n::*"], "{data}");
    assert_eq!(has_edge(&data, "src/m.rs", "src/n.rs"), unknown.is_empty());
    unknown.is_empty()
}
/// The attributes of `rows` that leave the glob unknown when they precede `item` in
/// `src/m.rs` (an outer attribute) or open the file (an inner one).
fn attributes_hiding_g(rows: &[&str], item: &str) -> Vec<String> {
    rows.iter()
        .filter(|attributes| {
            let source = if attributes.starts_with("#!") {
                format!("{attributes}\nuse crate::n::*;\n{item}\nfn f() {{ g(); }}\n")
            } else {
                format!("use crate::n::*;\n{attributes} {item}\nfn f() {{ g(); }}\n")
            };
            !resolves_past_attribute(&source)
        })
        .map(|attributes| (*attributes).to_owned())
        .collect()
}
const BUILT_IN_INERT: &[&str] = &[
    "allow(dead_code)",
    "warn(unused)",
    "deny(unused)",
    "forbid(unsafe_code)",
    "expect(dead_code)",
    "doc = \"x\"",
    "ignore",
    "should_panic(expected = \"x\")",
    "track_caller",
    "non_exhaustive",
    "deprecated(note = \"x\")",
    "link(name = \"x\")",
    "recursion_limit = \"256\"",
    "no_main",
    "global_allocator",
    "rustfmt::skip",
    "clippy::msrv = \"1.80\"",
];

/// Owner ruling 2026-11-17 (a): a built-in inert attribute or a tool attribute binds no
/// name, so its outer form leaves the scope resolvable. Before, only `allow`, `warn`,
/// `deny`, `forbid` and `doc` did.
#[test]
fn references_rust_built_in_inert_outer_attributes_keep_their_scope_resolvable() {
    let rows: Vec<_> = BUILT_IN_INERT.iter().map(|a| format!("#[{a}]")).collect();
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    assert_eq!(
        attributes_hiding_g(&rows, "pub fn b() {}"),
        Vec::<String>::new()
    );
}

/// Owner ruling 2026-11-17 (a): the inner form of the same attributes leaves its module
/// resolvable. Before, every inner attribute other than `cfg` and `cfg_attr` made it opaque.
#[test]
fn references_rust_built_in_inert_inner_attributes_keep_their_module_resolvable() {
    let rows: Vec<_> = BUILT_IN_INERT.iter().map(|a| format!("#![{a}]")).collect();
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    assert_eq!(attributes_hiding_g(&rows, ""), Vec::<String>::new());
}

/// Owner ruling 2026-11-17 (b): a derive helper is inert after a derive on the same item
/// that registers it, also through a path, a list or another attribute in between.
#[test]
fn references_rust_derive_helper_after_its_registering_derive_keeps_its_scope_resolvable() {
    let rows = [
        "#[derive(Serialize)] #[serde(rename_all = \"camelCase\")]",
        "#[derive(Debug, serde::Deserialize)] #[serde(default)]",
        "#[derive(Serialize)] #[allow(dead_code)] #[serde(default)]",
        "#[derive(Parser)] #[command(version)]",
        "#[derive(clap::Parser)] #[arg(long)]",
        "#[derive(Args)] #[group(id = \"g\")]",
        "#[derive(Subcommand)] #[clap(rename_all = \"kebab\")]",
        "#[derive(ValueEnum)] #[value(rename_all = \"lower\")]",
        "#[derive(thiserror::Error)] #[error(\"x\")]",
    ];
    assert_eq!(
        attributes_hiding_g(&rows, "pub struct S {}"),
        Vec::<String>::new()
    );
}

/// Owner ruling 2026-11-17 (b): without a derive that registers it, a helper's name is an
/// ordinary attribute macro, which could bind any name.
#[test]
fn references_rust_derive_helper_without_a_registering_derive_keeps_its_scope_unknown() {
    let rows = [
        "#[serde(default)]",
        "#[command(version)]",
        "#[arg(long)]",
        "#[value(rename_all = \"lower\")]",
        "#[group(id = \"g\")]",
        "#[clap(rename_all = \"kebab\")]",
        "#[error(\"x\")]",
        "#![serde(default)]",
        // A derive under `cfg_attr` is not read.
        "#[cfg_attr(feature = \"x\", derive(Serialize))] #[serde(default)]",
    ];
    assert_eq!(attributes_hiding_g(&rows, "pub struct S {}"), rows);
    // The derive belongs to the item it precedes, not to the next one.
    assert!(!resolves_past_attribute(
        "use crate::n::*;\n#[derive(Serialize)] pub struct T {}\n\
         #[serde(default)] pub struct S {}\nfn f() { g(); }\n"
    ));
    assert!(resolves_past_attribute(
        "use crate::n::*;\n#[derive(Serialize)] pub struct T {}\n\
         #[derive(Serialize)] #[serde(default)] pub struct S {}\nfn f() { g(); }\n"
    ));
}

/// Owner ruling 2026-11-17 (b): a helper written before the derive that registers it is
/// not inert yet.
#[test]
fn references_rust_derive_helper_before_its_derive_keeps_its_scope_unknown() {
    let rows = [
        "#[serde(default)] #[derive(Serialize)]",
        "#[command(version)] #[derive(Parser)]",
        "#[error(\"x\")] #[derive(Error)]",
    ];
    assert_eq!(attributes_hiding_g(&rows, "pub struct S {}"), rows);
}

/// Owner ruling 2026-11-17 (b): a derive registers only its own helpers.
#[test]
fn references_rust_derive_helper_after_a_derive_that_does_not_register_it_keeps_its_scope_unknown()
{
    let rows = [
        "#[derive(Debug)] #[serde(default)]",
        "#[derive(Serialize)] #[error(\"x\")]",
        "#[derive(Error)] #[serde(default)]",
        "#[derive(ValueEnum)] #[command(version)]",
        "#[derive(Subcommand)] #[value(rename_all = \"lower\")]",
    ];
    assert_eq!(attributes_hiding_g(&rows, "pub struct S {}"), rows);
}

/// Owner ruling 2026-11-17: attribute macros and the attributes the ruling leaves out
/// still make their scope opaque, and a built-in's name is matched whole. `tokio` and
/// `async_trait` stay opaque here: no manifest proves their package.
#[test]
fn references_rust_attribute_macros_outside_the_ruling_keep_their_scope_unknown() {
    let rows = [
        "#[tokio::main]",
        "#[tokio::test]",
        "#[async_trait]",
        "#[macro_use]",
        "#![no_std]",
        "#![no_implicit_prelude]",
        "#[docs]",
        "#[inline_always]",
        "#[::allow(dead_code)]",
    ];
    assert_eq!(attributes_hiding_g(&rows, "pub fn b() {}"), rows);
}

/// #1191: a macro call inside a `static` or `const` initializer is an expression, which
/// cannot bind a module item, so the module's other paths stay resolvable.
#[test]
fn references_rust_macro_in_a_static_or_const_initializer_keeps_its_module_resolvable() {
    let items = [
        "static S: String = format!(\"x\");",
        "pub const C: usize = y!();",
        "const C: [u8; 1] = [y!()];",
        "const C: usize = { y!() };",
    ];
    let hiding: Vec<_> = items
        .iter()
        .filter(|item| {
            !resolves_past_attribute(&format!("use crate::n::*;\n{item}\nfn f() {{ g(); }}\n"))
        })
        .collect();
    assert_eq!(hiding, Vec::<&&str>::new());
    // The reported shape: the module resolves, and a path beside the macro call in the
    // initializer stays unknown.
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod n;"),
        (
            "src/m.rs",
            "use crate::n::*;\nstatic S: Lazy<String> = Lazy::new(|| format!(\"x\"));\nfn f() { g(); }\n",
        ),
        ("src/n.rs", "pub fn g() {}"),
    ]);
    let data = references::project(&input, &["src/m.rs".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    let unknown: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["site"]["spelling"].as_str().unwrap())
        .collect();
    assert_eq!(unknown, ["Lazy::new"], "{data}");
    assert!(has_edge(&data, "src/m.rs", "src/n.rs"), "{data}");
    // A `const` in a block confines its initializer's macro call the same way.
    assert_eq!(
        macro_opacity_lines("fn f() { const C: u8 = y!(); m::g(); }\n"),
        (vec![2], 0)
    );
}

/// #1191 guard: a macro call standing as an item could bind any name in its module.
#[test]
fn references_rust_item_position_macro_keeps_its_module_unknown() {
    for item in ["y!();", "y! { }", "static S: u8 = 0; y!();"] {
        assert!(
            !resolves_past_attribute(&format!("use crate::n::*;\n{item}\nfn f() {{ g(); }}\n")),
            "{item}"
        );
    }
}

#[test]
fn references_rust_root_only_standard_library_import_does_not_shadow_itself() {
    let input = snapshot(&[("src/lib.rs", "use std;")]);
    let data = project_rust_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    let pair = &data["production"][0];
    assert_eq!(pair["source"]["path"], "src/lib.rs");
    assert_eq!(pair["target"]["kind"], "externalPackage");
    assert_eq!(pair["target"]["package"], "std");
    assert_eq!(pair["target"]["standardLibrary"], true);
    assert_eq!(pair["count"], 1);
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["externalPackages"].as_array().unwrap().len(), 1);
    assert_eq!(module_paths(&data), ["src/lib.rs"]);
}

#[test]
fn references_rust_private_named_import_shadows_public_star_forwarding() {
    let input = snapshot(&[
        ("src/lib.rs", "mod m; mod n; mod other; use crate::n::*;"),
        ("src/m.rs", "pub fn a() {}"),
        ("src/n.rs", "use crate::other::a; pub use crate::m::*;"),
        ("src/other.rs", "pub fn a() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_rust_private_item_cannot_be_imported_from_parent_scope() {
    let input = snapshot(&[
        ("src/lib.rs", "mod n; use crate::n::private;"),
        ("src/n.rs", "fn private() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_rust_root_only_dependency_import_does_not_shadow_itself() {
    let mut input = snapshot(&[("src/lib.rs", "use serde;")]);
    let source_set_id = input.documents[0].key.source_set_id.clone();
    let manifest = b"[package]\nname = 'fixture'\nversion = '0.1.0'\n[dependencies]\nserde = '1'\n";
    input.manifests.push(references::external::ManifestInput {
        source_set_id,
        native_revision_id: "selected-native-revision".into(),
        dependency_hash: "captured-dependencies".into(),
        path: "Cargo.toml".into(),
        content_hash: Some(hex::encode(Sha256::digest(manifest))),
        bytes: Some(manifest.to_vec()),
    });
    let data = project_rust_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    let pair = &data["production"][0];
    assert_eq!(pair["target"]["kind"], "externalPackage");
    assert_eq!(pair["target"]["package"], "serde");
    assert_eq!(pair["target"]["standardLibrary"], false);
    assert_eq!(pair["count"], 1);
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["externalPackages"].as_array().unwrap().len(), 1);
}

#[test]
fn references_rust_conditional_local_wildcard_blocks_standard_library_fallback() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod local; use crate::local::*; use std::Item;",
        ),
        (
            "src/local.rs",
            "#[cfg(feature = \"optional\")] pub mod std { pub struct Item; }",
        ),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert!(
        data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|unknown| { unknown["site"]["spelling"] == "std::Item" })
    );
}

#[test]
fn references_rust_opaque_local_bindings_block_standard_library_fallback() {
    let input = snapshot(&[("src/lib.rs", "make_bindings!(); use std::Item;")]);
    let data = project_rust_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty());
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"][0]["site"]["spelling"], "std::Item");
}

fn retain_rust_manifest(input: &mut Snapshot, bytes: &[u8]) {
    let source_set_id = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "src/lib.rs")
        .unwrap()
        .key
        .source_set_id
        .clone();
    input.manifests.push(references::external::ManifestInput {
        source_set_id,
        native_revision_id: "selected-native-revision".into(),
        dependency_hash: "captured-dependencies".into(),
        path: "Cargo.toml".into(),
        content_hash: Some(hex::encode(Sha256::digest(bytes))),
        bytes: Some(bytes.to_vec()),
    });
}

#[test]
fn references_rust_comments_preserve_custom_path_module_uncertainty() {
    for comment in ["// custom module", "/* custom module */"] {
        let source = format!(
            "#[path = \"actual.rs\"] {comment}\nmod store; fn f() {{ crate::store::run(); }}"
        );
        let input = snapshot(&[
            ("src/lib.rs", &source),
            ("src/store.rs", "pub fn run() {}"),
            ("src/actual.rs", "pub fn run() {}"),
        ]);
        let data = project_rust_source(&input, 20);
        // The one mapped site is the `#[path]` reach site (#1271), to the file it names.
        assert_eq!(rust_targets(&data), ["src/actual.rs"], "{data}");
        assert_eq!(data["counts"]["mappedSites"], 1, "{data}");
        assert_eq!(data["counts"]["unresolvedSites"], 1, "{data}");
    }
}

#[test]
fn references_rust_comments_preserve_cfg_module_uncertainty() {
    for comment in ["// optional module", "/* optional module */"] {
        let source = format!(
            "#[cfg(feature = \"optional\")] {comment}\nmod store; fn f() {{ crate::store::run(); }}"
        );
        let input = snapshot(&[("src/lib.rs", &source), ("src/store.rs", "pub fn run() {}")]);
        let data = project_rust_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0, "{data}");
        assert_eq!(data["counts"]["unresolvedSites"], 1, "{data}");
    }
}

#[test]
fn references_rust_qualified_local_star_path_survives_standard_library_star() {
    let input = snapshot(&[
        (
            "src/lib.rs",
            "mod outer; use crate::outer::*; use std::collections::*; fn f() { inner::g(); }",
        ),
        ("src/outer.rs", "pub mod inner;"),
        ("src/outer/inner.rs", "pub fn g() {}"),
    ]);
    let data = project_rust_source(&input, 20);
    assert!(
        has_edge(&data, "src/lib.rs", "src/outer/inner.rs"),
        "{data}"
    );
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/outer/inner.rs")["count"],
        1,
        "{data}"
    );
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/outer/inner.rs")["sites"][0]["spelling"],
        "inner::g"
    );
    assert_eq!(data["counts"]["mappedSites"], 3, "{data}");
    assert_eq!(data["counts"]["unresolvedSites"], 0, "{data}");
}

#[test]
fn references_rust_public_local_star_forwarding_survives_dependency_star() {
    let mut input = snapshot(&[
        (
            "src/lib.rs",
            "mod origin; mod facade; use crate::facade::*; fn user() { a(); }",
        ),
        ("src/facade.rs", "pub use crate::origin::*; pub use dep::*;"),
        ("src/origin.rs", "pub fn a() {}"),
    ]);
    // Edition 2018 or later: in a 2015 crate `dep::*` would start at the crate root, whose
    // glob could bind `dep` (#1166).
    retain_rust_manifest(
        &mut input,
        b"[package]\nname = 'fixture'\nversion = '0.1.0'\nedition = '2021'\n\
          [dependencies]\ndep = '1'\n",
    );
    let data = project_rust_source(&input, 20);
    assert!(has_edge(&data, "src/lib.rs", "src/origin.rs"), "{data}");
    assert_eq!(
        edge(&data, "production", "src/lib.rs", "src/origin.rs")["count"],
        1,
        "{data}"
    );
    assert!(!has_edge(&data, "src/lib.rs", "src/facade.rs"));
    assert_eq!(data["counts"]["mappedSites"], 1, "{data}");
    assert_eq!(data["counts"]["unresolvedSites"], 0, "{data}");
}

#[test]
fn references_rust_normal_checkout_all_sources_share_scaled_work_budget() {
    let methods = |count: usize| {
        (0..count)
            .map(|method| {
                format!(
                    r#"pub fn calculate{method}(amount: i64, multiplier: i64) -> i64 {{
    let base = (amount + 7) * (multiplier + 1);
    let weight = (amount + 11) * (multiplier + 2) + (amount & 255);
    let mut result = base + weight;
    for step in 0..4 {{
        if (step & 1) == 0 {{
            result = result * 31 + amount * step;
        }} else {{
            result = result - multiplier * step;
        }}
    }}
    (result + base) * (multiplier + 1) + (weight & 1023)
}}
"#
                )
            })
            .collect::<String>()
    };
    let mut root = String::new();
    for index in 0..499 {
        root.push_str(&format!("pub mod service_{index:03};"));
        if index % 5 == 4 {
            root.push('\n');
        }
    }
    root.push('\n');
    root.push_str(&methods(1));
    let body = methods(9);
    let mut files = vec![("src/lib.rs".to_owned(), root)];
    for index in 0..499 {
        let mut source = String::from("pub fn run() {\n");
        for offset in 1..=3 {
            let target = (index + offset) % 499;
            source.push_str(&format!(
                "    crate::service_{target:03}::calculate0(7, 3);\n"
            ));
        }
        source.push_str("}\n");
        source.push_str(&body);
        files.push((format!("src/service_{index:03}.rs"), source));
    }
    assert_eq!(files.len(), 500);
    assert!(
        files
            .iter()
            .all(|(_, text)| (100..=200).contains(&text.lines().count()))
    );
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let input = snapshot(&borrowed);
    assert_eq!(input.documents.len(), 500);
    let data = scaled_checkout_projection(&input, 1);
    assert_eq!(data["counts"]["mappedSites"], 499 * 3);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["production"].as_array().unwrap().len(), 499 * 3);
    assert_eq!(module_paths(&data).len(), 500);
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert!(data["unresolved"].as_array().unwrap().is_empty());
    for index in 0..499 {
        let source = format!("src/service_{index:03}.rs");
        for offset in 1..=3 {
            let target = (index + offset) % 499;
            let pair = edge(
                &data,
                "production",
                &source,
                &format!("src/service_{target:03}.rs"),
            );
            assert_eq!(pair["count"], 1);
            assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
            assert!(
                pair["sites"][0]["ownerSyntaxId"]
                    .as_str()
                    .is_some_and(|sid| !sid.is_empty())
            );
        }
    }
}

/// A name lookup reads only the imports that can bind it (#894). Every glob child's lookup
/// of `items` in the hub used to clone and scan the hub's 1,501 imports, and the hub's own
/// exports did so once per exported name, so the work grew as names times imports. That
/// exceeded this snapshot's ~5.2M allowance. Indexed lookups use about 0.8M of it.
#[test]
fn references_rust_glob_children_of_a_hub_with_many_imports_stay_within_budget() {
    const NAMES: usize = 1500;
    const CHILDREN: usize = 8;
    const CALLS: usize = 10;
    let items: String = (0..NAMES)
        .map(|i| format!("pub fn n{i:04}() {{}}\n"))
        .collect();
    let list: Vec<String> = (0..NAMES).map(|i| format!("n{i:04}")).collect();
    let mut hub = format!(
        "pub use crate::items;\npub use crate::items::{{{}}};\n",
        list.join(", ")
    );
    for child in 0..CHILDREN {
        hub.push_str(&format!("pub mod child_{child:02};\n"));
    }
    let children: Vec<(String, String)> = (0..CHILDREN)
        .map(|child| {
            let calls: String = (0..CALLS)
                .map(|k| format!("    items::n{:04}();\n", child * CALLS + k))
                .collect();
            (
                format!("src/hub/child_{child:02}.rs"),
                format!("use super::*;\npub fn run() {{\n{calls}}}\n"),
            )
        })
        .collect();
    let mut files = vec![
        ("src/lib.rs", "pub mod items;\npub mod hub;\n"),
        ("src/items.rs", items.as_str()),
        ("src/hub.rs", hub.as_str()),
    ];
    files.extend(
        children
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    let input = snapshot(&files);
    let data = references::project(&input, &["src/hub/**".into()], 1, &mut || Ok(()))
        .expect("indexed import lookups fit the scaled allowance")
        .data;
    for child in [0, CHILDREN - 1] {
        let source = format!("src/hub/child_{child:02}.rs");
        let pair = edge(&data, "production", &source, "src/items.rs");
        assert_eq!(pair["kindCounts"]["call"], CALLS, "{pair}");
    }
}

#[test]
fn references_rust_repository_src_projects_within_existing_work_budget() {
    // Use this build's checkout, not a runtime Cargo environment variable or the
    // caller's working directory. Index a disposable copy through the same
    // native-backed snapshot helper as the small fixtures.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut pending = vec![root.join("src")];
    let mut sources = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                sources.push((relative, std::fs::read_to_string(path).unwrap()));
            }
        }
    }
    sources.sort_by(|a, b| a.0.cmp(&b.0));
    let files: Vec<_> = sources
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let mut input = snapshot(&files);
    retain_rust_manifest(&mut input, &std::fs::read(root.join("Cargo.toml")).unwrap());
    assert_eq!(input.documents.len(), sources.len());
    for path in ["src/store.rs", "src/model.rs"] {
        assert!(input.documents.iter().any(|doc| doc.key.path == path));
    }
    for paths in [
        vec!["src/store.rs".into(), "src/model.rs".into()],
        vec!["src/**".into()],
    ] {
        let result = references::project(&input, &paths, 1, &mut || Ok(()));
        assert!(
            result.is_ok(),
            "repository src projection {paths:?} must fit the existing budget: {result:?}"
        );
        let data = result.unwrap().data;
        assert_eq!(
            data["counts"]["scannedDocuments"],
            if paths.len() == 2 { 2 } else { sources.len() },
            "{paths:?}"
        );
        assert!(data["counts"]["mappedSites"].as_u64().unwrap() > 0);
        let modules = module_paths(&data);
        for path in ["src/store.rs", "src/model.rs"] {
            assert!(modules.contains(&path), "{paths:?}: {path}");
        }
    }
}

fn project_java_source(input: &Snapshot, limit: usize) -> Value {
    references::project(input, &["app/Use.java".into()], limit, &mut || Ok(()))
        .unwrap()
        .data
}

#[test]
fn references_java_public_top_level_inventory_uses_declared_package_and_final_owners() {
    let input = snapshot(&[
        ("app/Use.java", "package app; import pkg.*; class Use {}"),
        (
            "odd/Class.java",
            "package pkg; public class C { public class Nested {} }",
        ),
        ("odd/Interface.java", "package pkg; public interface I {}"),
        ("odd/Enum.java", "package pkg; public enum E { VALUE }"),
        (
            "odd/Record.java",
            "package pkg; public record R(int value) {}",
        ),
        ("odd/Hidden.java", "package pkg; class Hidden {}"),
        ("odd/Child.java", "package pkg.child; public class Child {}"),
        ("pkg/Decoy.java", "package elsewhere; public class Decoy {}"),
        ("pkg/Default.java", "public class Default {}"),
    ]);
    let data = project_java_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 4, "{data}");
    for target in [
        "odd/Class.java",
        "odd/Enum.java",
        "odd/Interface.java",
        "odd/Record.java",
    ] {
        assert_eq!(
            edge(&data, "production", "app/Use.java", target)["count"],
            1
        );
    }
    assert_eq!(
        module_paths(&data),
        [
            "app/Use.java",
            "odd/Class.java",
            "odd/Enum.java",
            "odd/Interface.java",
            "odd/Record.java"
        ]
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_java_single_import_and_top_level_type_shadow_only_the_matching_name() {
    for (source, explicit_target, unknowns) in [
        (
            "package app; import other.T; import pkg.*; class Use {}",
            Some("other/T.java"),
            0,
        ),
        (
            "package app; import pkg.*; import other.T; class Use {}",
            Some("other/T.java"),
            0,
        ),
        (
            "package app; import missing.T; import pkg.*; class Use {}",
            None,
            1,
        ),
        (
            "package app; import pkg.*; class T {} class Use {}",
            None,
            0,
        ),
    ] {
        let input = snapshot(&[
            ("app/Use.java", source),
            ("types/T.java", "package pkg; public class T {}"),
            ("types/Keep.java", "package pkg; public class Keep {}"),
            ("other/T.java", "package other; public class T {}"),
        ]);
        let data = project_java_source(&input, 20);
        assert!(
            !has_edge(&data, "app/Use.java", "types/T.java"),
            "{source}: {data}"
        );
        assert_eq!(
            edge(&data, "production", "app/Use.java", "types/Keep.java")["count"],
            1
        );
        assert_eq!(
            has_edge(&data, "app/Use.java", "other/T.java"),
            explicit_target.is_some()
        );
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            1 + usize::from(explicit_target.is_some())
        );
        assert_eq!(
            data["counts"]["mappedSites"],
            1 + usize::from(explicit_target.is_some())
        );
        assert_eq!(data["counts"]["unresolvedSites"], unknowns);
    }
}

#[test]
fn references_java_inner_and_unrelated_types_do_not_shadow_compilation_unit_imports() {
    for source in [
        "package app; import pkg.*; class Use { void f() { class T {} } }",
        "package app; import pkg.*; class Use { class T {} }",
        "package app; import pkg.*; class Use<T> { <Keep> void f() {} }",
    ] {
        let input = snapshot(&[
            ("app/Use.java", source),
            ("app/Unrelated.java", "package elsewhere; class T {}"),
            ("types/T.java", "package pkg; public class T {}"),
            ("types/Keep.java", "package pkg; public class Keep {}"),
        ]);
        let data = project_java_source(&input, 20);
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            2,
            "{source}: {data}"
        );
        for target in ["types/T.java", "types/Keep.java"] {
            assert_eq!(
                edge(&data, "production", "app/Use.java", target)["count"],
                1
            );
        }
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
}

#[test]
fn references_java_duplicate_qualified_types_keep_partial_positives_and_full_catalog_collisions() {
    let mut input = snapshot(&[
        ("app/Use.java", "package app; import pkg.*; class Use {}"),
        ("types/Good.java", "package pkg; public class Good {}"),
        ("types/Also.java", "package pkg; public class Also {}"),
        ("one/T.java", "package pkg; public class T {}"),
        ("two/T.java", "package pkg; public class T {}"),
        (
            "unrelated/Other.java",
            "package other; import missing.*; public class Other {}",
        ),
    ]);
    let data = project_java_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 2, "{data}");
    for target in ["types/Good.java", "types/Also.java"] {
        assert_eq!(
            edge(&data, "production", "app/Use.java", target)["count"],
            1
        );
    }
    for target in ["one/T.java", "two/T.java"] {
        assert!(!has_edge(&data, "app/Use.java", target));
    }
    assert_eq!(data["counts"]["scannedDocuments"], 1);
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
    assert_eq!(data["unresolved"][0]["site"]["spelling"], "import pkg.*;");
    assert_eq!(
        module_paths(&data),
        ["app/Use.java", "types/Also.java", "types/Good.java"]
    );
    let all = project(&input);
    let source_rows: Vec<_> = all["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == "app/Use.java")
        .cloned()
        .collect();
    assert_eq!(data["production"], serde_json::json!(source_rows));
    let source_unknowns: Vec<_> = all["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == "app/Use.java")
        .cloned()
        .collect();
    assert_eq!(data["unresolved"], serde_json::json!(source_unknowns));
    input.documents.reverse();
    for doc in &mut input.documents {
        doc.declarations.reverse();
    }
    assert_eq!(data, project_java_source(&input, 20));
}

#[test]
fn references_java_competing_package_wildcards_never_choose_distinct_same_named_types() {
    for source in [
        "package app; import left.*; import right.*; class Use {}",
        "package app; import right.*; import left.*; class Use {}",
    ] {
        let input = snapshot(&[
            ("app/Use.java", source),
            ("left/T.java", "package left; public class T {}"),
            ("right/T.java", "package right; public class T {}"),
            ("left/Good.java", "package left; public class Good {}"),
            ("right/Other.java", "package right; public class Other {}"),
        ]);
        let data = project_java_source(&input, 20);
        assert_eq!(data["production"].as_array().unwrap().len(), 2, "{data}");
        for target in ["left/Good.java", "right/Other.java"] {
            assert_eq!(
                edge(&data, "production", "app/Use.java", target)["count"],
                1
            );
        }
        for target in ["left/T.java", "right/T.java"] {
            assert!(!has_edge(&data, "app/Use.java", target));
        }
        assert_eq!(data["counts"]["mappedSites"], 2);
        assert_eq!(data["counts"]["unresolvedSites"], 2);
        let spellings: Vec<_> = data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["site"]["spelling"].as_str().unwrap())
            .collect();
        assert_eq!(spellings.len(), 2);
        assert!(spellings.contains(&"import left.*;"));
        assert!(spellings.contains(&"import right.*;"));
    }
}

#[test]
fn references_java_repeated_identical_imports_deduplicate_candidates_not_observed_sites() {
    let source = "package app;\nimport pkg.*;\nimport pkg.*;\nclass Use { T value; }";
    let input = snapshot(&[
        ("app/Use.java", source),
        ("types/T.java", "package pkg; public class T {}"),
    ]);
    let complete = project_java_source(&input, 20);
    let clipped = project_java_source(&input, 1);
    for data in [&complete, &clipped] {
        let pair = edge(data, "production", "app/Use.java", "types/T.java");
        assert_eq!(pair["count"], 2, "{data}");
        assert_eq!(data["counts"]["mappedSites"], 2);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        assert_eq!(data["production"].as_array().unwrap().len(), 1);
        assert_eq!(module_paths(data), ["app/Use.java", "types/T.java"]);
    }
    assert_eq!(complete["modules"], clipped["modules"]);
    assert_eq!(
        edge(&complete, "production", "app/Use.java", "types/T.java")["sites"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        edge(&clipped, "production", "app/Use.java", "types/T.java")["sites"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        edge(&clipped, "production", "app/Use.java", "types/T.java")["omittedSites"],
        1
    );

    let named = snapshot(&[
        (
            "app/Use.java",
            "package app; import pkg.T; import pkg.T; class Use { T value; }",
        ),
        ("types/T.java", "package pkg; public class T {}"),
    ]);
    let data = project_java_source(&named, 20);
    let pair = edge(&data, "production", "app/Use.java", "types/T.java");
    assert_eq!(pair["count"], 2, "{data}");
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    let spellings: Vec<_> = pair["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["spelling"].as_str().unwrap())
        .collect();
    assert_eq!(spellings, ["import pkg.T;", "import pkg.T;"]);
}

#[test]
fn references_java_empty_and_fully_shadowed_packages_keep_distinct_visible_coverage() {
    let mut reasons = Vec::new();
    for (source, provider) in [
        (
            "package app; import pkg.*; class Use {}",
            "package pkg; class Hidden {}",
        ),
        (
            "package app; import pkg.*; class T {} class Use {}",
            "package pkg; public class T {}",
        ),
    ] {
        let input = snapshot(&[("app/Use.java", source), ("types/Provider.java", provider)]);
        let data = project_java_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
        reasons.push(data["unresolved"][0]["reason"].as_str().unwrap().to_owned());
    }
    assert_ne!(reasons[0], reasons[1]);
}

#[test]
fn references_java_single_type_and_maximal_qualified_type_are_independent_sites() {
    let input = snapshot(&[
        (
            "app/Use.java",
            "package app; import pkg.T; class Use { pkg.T value; }",
        ),
        ("types/T.java", "package pkg; public class T {}"),
    ]);
    let data = project_java_source(&input, 20);
    let pair = edge(&data, "production", "app/Use.java", "types/T.java");
    assert_eq!(pair["count"], 2, "{data}");
    assert_eq!(pair["sites"][0]["spelling"], "import pkg.T;");
    assert_eq!(pair["sites"][0]["relationKind"], "import");
    assert_eq!(pair["sites"][1]["spelling"], "pkg.T");
    assert_eq!(pair["sites"][1]["relationKind"], "reference");
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_java_static_and_nested_type_imports_remain_unsupported() {
    let input = snapshot(&[
        (
            "app/Use.java",
            "package app; import static pkg.Outer.*; import static pkg.Outer.member; import pkg.Outer.Inner; class Use {}",
        ),
        (
            "types/Outer.java",
            "package pkg; public class Outer { public static class Inner {} public static int member; }",
        ),
    ]);
    let data = project_java_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 3);
    let spellings: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["site"]["spelling"].as_str().unwrap())
        .collect();
    assert_eq!(
        spellings,
        [
            "import static pkg.Outer.*;",
            "import static pkg.Outer.member;",
            "import pkg.Outer.Inner;"
        ]
    );
}

#[test]
fn references_java_unsupported_known_export_and_missing_native_proof_keep_other_names() {
    for remove_native in [false, true] {
        let uncertain = if remove_native {
            "package pkg; public class Uncertain {}"
        } else {
            "package pkg; public @interface Uncertain {}"
        };
        let mut input = snapshot(&[
            ("app/Use.java", "package app; import pkg.*; class Use {}"),
            ("types/Good.java", "package pkg; public class Good {}"),
            ("types/Uncertain.java", uncertain),
        ]);
        if remove_native {
            let doc = input
                .documents
                .iter_mut()
                .find(|doc| doc.key.path == "types/Uncertain.java")
                .unwrap();
            doc.declarations
                .retain(|row| row.name.as_deref() != Some("Uncertain"));
        }
        let data = project_java_source(&input, 20);
        assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
        assert_eq!(
            edge(&data, "production", "app/Use.java", "types/Good.java")["count"],
            1
        );
        assert!(!has_edge(&data, "app/Use.java", "types/Uncertain.java"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn references_java_source_roles_ranges_and_native_proof_closure_survive_clipping() {
    let input = snapshot(&[
        (
            "src/main/java/app/Use.java",
            "package app;\nimport pkg.*;\nimport pkg.*;\nclass Use {}",
        ),
        (
            "src/test/java/app/UseTest.java",
            "package app;\nimport pkg.*;\nclass UseTest {}",
        ),
        ("providers/T.java", "package pkg; public class T {}"),
        (
            "providers/Unrelated.java",
            "package other; public class Unrelated {}",
        ),
    ]);
    let paths = [
        "src/main/java/app/Use.java".into(),
        "src/test/java/app/UseTest.java".into(),
    ];
    let complete = references::project(&input, &paths, 20, &mut || Ok(()))
        .unwrap()
        .data;
    let clipped = references::project(&input, &paths, 1, &mut || Ok(()))
        .unwrap()
        .data;
    for data in [&complete, &clipped] {
        assert_eq!(
            module_paths(data),
            [
                "providers/T.java",
                "src/main/java/app/Use.java",
                "src/test/java/app/UseTest.java"
            ]
        );
        assert_eq!(data["counts"]["mappedSites"], 3);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        for (section, role, path, count) in [
            ("production", "production", "src/main/java/app/Use.java", 2),
            ("tests", "test", "src/test/java/app/UseTest.java", 1),
        ] {
            let pair = edge(data, section, path, "providers/T.java");
            assert_eq!(pair["count"], count);
            let doc = input
                .documents
                .iter()
                .find(|doc| doc.key.path == path)
                .unwrap();
            let owner = doc
                .declarations
                .iter()
                .find(|row| row.kind == "module" && row.ancestors.is_empty())
                .unwrap();
            assert_eq!(serde_json::to_value(owner.role).unwrap(), role);
            for site in pair["sites"].as_array().unwrap() {
                let start = site["range"]["start"].as_u64().unwrap() as usize;
                let end = site["range"]["end"].as_u64().unwrap() as usize;
                assert_eq!(&doc.file.text[start..end], "import pkg.*;");
                assert_eq!(site["spelling"], "import pkg.*;");
                assert_eq!(site["ownerSyntaxId"], owner.syntax_id);
                assert_eq!(site["role"], role);
                assert_eq!(site["relationKind"], "import");
                assert!(site["callId"].is_null());
                assert_eq!(
                    site["lines"]["start"],
                    doc.file.text[..start]
                        .bytes()
                        .filter(|byte| *byte == b'\n')
                        .count()
                        + 1
                );
                assert_eq!(site["lines"]["end"], site["lines"]["start"]);
            }
        }
        for module in data["modules"].as_array().unwrap() {
            let path = module["identity"]["path"].as_str().unwrap();
            let doc = input
                .documents
                .iter()
                .find(|doc| doc.key.path == path)
                .unwrap();
            let native = doc
                .declarations
                .iter()
                .find(|row| row.kind == "module" && row.ancestors.is_empty())
                .unwrap();
            assert_eq!(module["identity"]["sid"], native.syntax_id);
            assert_eq!(module["revisionId"], *native.revision_id);
            assert_eq!(module["provenanceId"], *native.provenance_id);
            assert_eq!(module["contentHash"], doc.file.hash);
        }
    }
    assert_eq!(complete["modules"], clipped["modules"]);
    assert_eq!(
        edge(
            &clipped,
            "production",
            "src/main/java/app/Use.java",
            "providers/T.java"
        )["omittedSites"],
        1
    );
}

#[test]
fn references_java_standard_library_labels_are_package_only_and_share_descriptor_identity() {
    let input = snapshot(&[(
        "app/Use.java",
        "package app; import java.util.*; import java.util.List; import javax.swing.*; class Use { java.util.List value; }",
    )]);
    let data = project_java_source(&input, 20);
    assert_eq!(data["referencesVersion"], "references:v2");
    assert_eq!(data["production"].as_array().unwrap().len(), 2, "{data}");
    assert_eq!(data["externalPackages"].as_array().unwrap().len(), 2);
    assert_eq!(data["counts"]["mappedSites"], 4);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(module_paths(&data), ["app/Use.java"]);
    let source_set = &input.documents[0].key.source_set_id;
    for package in ["java", "javax"] {
        let pair = data["production"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["target"]["package"] == package)
            .unwrap();
        assert_eq!(
            pair["target"],
            serde_json::json!({"kind":"externalPackage", "sourceSetId":source_set, "language":"java", "package":package, "standardLibrary":true})
        );
        assert_eq!(pair["count"], if package == "java" { 3 } else { 1 });
        let descriptor = data["externalPackages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["identity"] == pair["target"])
            .unwrap();
        assert_eq!(descriptor["ecosystem"], "java");
        let evidence = descriptor["evidence"].as_array().unwrap();
        assert!(!evidence.is_empty());
        for item in evidence {
            assert_eq!(item["kind"], "standardLibraryCatalog");
            assert_eq!(item["entry"], package);
            assert!(!item["catalog"].as_str().unwrap().is_empty());
        }
    }
}

#[test]
fn references_java_external_wildcards_do_not_erase_proved_local_names_or_fix_local_collisions() {
    for (external, unknowns) in [("java.util", 0), ("thirdparty", 1)] {
        let source =
            format!("package app; import pkg.*; import {external}.*; class Use {{ Local value; }}");
        let input = snapshot(&[
            ("app/Use.java", &source),
            ("types/Local.java", "package pkg; public class Local {}"),
        ]);
        let data = project_java_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "app/Use.java", "types/Local.java")["count"],
            1,
            "{data}"
        );
        assert_eq!(
            data["counts"]["mappedSites"],
            if unknowns == 0 { 2 } else { 1 }
        );
        assert_eq!(data["counts"]["unresolvedSites"], unknowns);
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            if unknowns == 0 { 2 } else { 1 }
        );
    }
    let input = snapshot(&[
        (
            "app/Use.java",
            "package app; import pkg.*; import java.util.*; class Use {}",
        ),
        ("one/T.java", "package pkg; public class T {}"),
        ("two/T.java", "package pkg; public class T {}"),
    ]);
    let data = project_java_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    assert_eq!(data["production"][0]["target"]["package"], "java");
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(module_paths(&data), ["app/Use.java"]);
}

#[test]
fn references_java_undeclared_and_near_standard_library_roots_stay_unknown() {
    let input = snapshot(&[(
        "app/Use.java",
        "package app; import org.example.*; import javaish.T; import javaxfoo.*; class Use {}",
    )]);
    let data = project_java_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 3);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 3);
}

#[test]
fn references_java_cancellation_is_atomic_with_a_native_backed_inventory() {
    let input = snapshot(&[
        ("app/Use.java", "package app; import pkg.*; class Use {}"),
        ("types/T.java", "package pkg; public class T {}"),
    ]);
    let error =
        references::project(&input, &[], 20, &mut || anyhow::bail!("cancelled")).unwrap_err();
    assert!(error.to_string().contains("cancelled"));
}

#[test]
fn references_java_qualified_type_roots_respect_lexical_type_binders_and_block_boundaries() {
    for (body, positive_occurrences) in [
        (
            "class Use<pkg> { pkg.T blocked; } class After { pkg.T good; }",
            vec![1],
        ),
        (
            "class Use { <pkg> void f() { pkg.T blocked; } void g() { pkg.T good; } }",
            vec![1],
        ),
        (
            "class Use { <pkg> Use() { pkg.T blocked; } void g() { pkg.T good; } }",
            vec![1],
        ),
        (
            "class Use { void f() { pkg.T before; { class pkg {} pkg.T blocked; } pkg.T after; } }",
            vec![0, 2],
        ),
        (
            "class Use { void f(int x) { switch (x) { case 0: class pkg {} break; default: pkg.T blocked; } pkg.T after; } }",
            vec![1],
        ),
        (
            "class Use { pkg.T blocked; class pkg {} } class After { pkg.T good; }",
            vec![1],
        ),
        (
            "enum Use { A; class pkg {} pkg.T blocked; } class After { pkg.T good; }",
            vec![1],
        ),
        (
            "record Use<pkg>() { void f() { pkg.T blocked; } } class After { pkg.T good; }",
            vec![1],
        ),
    ] {
        let source = format!("package app; import pkg.*; {body}");
        let input = snapshot(&[
            ("app/Use.java", &source),
            ("types/T.java", "package pkg; public class T {}"),
        ]);
        let data = project_java_source(&input, 20);
        let pair = edge(&data, "production", "app/Use.java", "types/T.java");
        let qualified_starts: Vec<_> = source
            .match_indices("pkg.T")
            .map(|(start, _)| start)
            .collect();
        let mut expected_positive_starts = vec![source.find("import pkg.*;").unwrap()];
        expected_positive_starts.extend(
            positive_occurrences
                .iter()
                .map(|&index| qualified_starts[index]),
        );
        let actual_positive_starts: Vec<_> = pair["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| site["range"]["start"].as_u64().unwrap() as usize)
            .collect();
        assert_eq!(
            actual_positive_starts, expected_positive_starts,
            "{body}: {data}"
        );
        assert_eq!(pair["count"], expected_positive_starts.len());
        let expected_unknown_starts: Vec<_> = qualified_starts
            .iter()
            .enumerate()
            .filter(|(index, _)| !positive_occurrences.contains(index))
            .map(|(_, &start)| start)
            .collect();
        let actual_unknown_starts: Vec<_> = data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["site"]["range"]["start"].as_u64().unwrap() as usize)
            .collect();
        assert_eq!(
            actual_unknown_starts, expected_unknown_starts,
            "{body}: {data}"
        );
        assert_eq!(
            data["counts"]["mappedSites"],
            expected_positive_starts.len()
        );
        assert_eq!(
            data["counts"]["unresolvedSites"],
            expected_unknown_starts.len()
        );
    }
}

#[test]
fn references_java_same_package_types_shadow_on_demand_but_not_single_type_imports() {
    for (source, explicit) in [
        ("package app; import pkg.*; class Use {}", false),
        (
            "package app; import other.T; import pkg.*; class Use {}",
            true,
        ),
    ] {
        let input = snapshot(&[
            ("app/Use.java", source),
            ("app/T.java", "package app; public class T {}"),
            ("types/T.java", "package pkg; public class T {}"),
            ("types/Keep.java", "package pkg; public class Keep {}"),
            ("other/T.java", "package other; public class T {}"),
        ]);
        let data = project_java_source(&input, 20);
        assert!(!has_edge(&data, "app/Use.java", "types/T.java"), "{data}");
        assert!(!has_edge(&data, "app/Use.java", "app/T.java"));
        assert_eq!(has_edge(&data, "app/Use.java", "other/T.java"), explicit);
        assert_eq!(
            edge(&data, "production", "app/Use.java", "types/Keep.java")["count"],
            1
        );
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            1 + usize::from(explicit)
        );
        assert_eq!(data["counts"]["mappedSites"], 1 + usize::from(explicit));
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
}

#[test]
fn references_java_test_only_type_cannot_prove_a_production_wildcard_export() {
    let input = snapshot(&[
        ("app/Use.java", "package app; import pkg.*; class Use {}"),
        ("types/Good.java", "package pkg; public class Good {}"),
        (
            "tests/TestOnly.java",
            "package pkg; public class TestOnly {}",
        ),
    ]);
    let test_doc = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "tests/TestOnly.java")
        .unwrap();
    let test_type = test_doc
        .declarations
        .iter()
        .find(|row| row.name.as_deref() == Some("TestOnly"))
        .unwrap();
    assert_eq!(serde_json::to_value(test_type.role).unwrap(), "test");
    let data = project_java_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
    assert_eq!(
        edge(&data, "production", "app/Use.java", "types/Good.java")["count"],
        1
    );
    assert!(!has_edge(&data, "app/Use.java", "tests/TestOnly.java"));
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_java_conflicting_single_type_imports_block_wildcard_fallback() {
    let input = snapshot(&[
        (
            "app/Use.java",
            "package app; import left.T; import right.T; import pkg.*; class Use {}",
        ),
        ("left/T.java", "package left; public class T {}"),
        ("right/T.java", "package right; public class T {}"),
        ("types/T.java", "package pkg; public class T {}"),
        ("types/Keep.java", "package pkg; public class Keep {}"),
    ]);
    let data = project_java_source(&input, 20);
    for target in ["types/T.java", "left/T.java", "right/T.java"] {
        assert!(!has_edge(&data, "app/Use.java", target), "{data}");
    }
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    let pair = edge(&data, "production", "app/Use.java", "types/Keep.java");
    assert_eq!(pair["count"], 1);
    assert_eq!(pair["sites"][0]["spelling"], "import pkg.*;");
    assert!(
        data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["site"]["spelling"] == "import pkg.*;")
    );
}

#[test]
fn references_java_unknown_static_on_demand_type_bindings_block_qualified_package_roots() {
    let input = snapshot(&[
        (
            "app/Use.java",
            "package app; import static unknown.Outer.*; class Use { pkg.T field; }",
        ),
        ("pkg/T.java", "package pkg; public class T {}"),
    ]);
    let data = project_java_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 2);
    let sites: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["site"]["spelling"].as_str().unwrap(),
                row["site"]["relationKind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        sites,
        [
            ("import static unknown.Outer.*;", "import"),
            ("pkg.T", "reference"),
        ]
    );
    assert_eq!(module_paths(&data), ["app/Use.java"]);
}

fn java_review_maven_snapshot() -> &'static Snapshot {
    static INPUT: std::sync::OnceLock<Snapshot> = std::sync::OnceLock::new();
    INPUT.get_or_init(|| {
        let sources: Vec<_> = (0..500)
            .map(|index| {
                let next: Vec<_> = (1..=3).map(|offset| (index + offset) % 500).collect();
                let mut text = format!("package com.example.p{index:03};\n");
                for target in &next {
                    text.push_str(&format!("import com.example.p{target:03}.*;\n"));
                }
                text.push_str(&format!("\npublic class Service{index:03} {{\n"));
                for (field, target) in next.iter().enumerate() {
                    text.push_str(&format!(
                        "    private Service{target:03} dependency{field};\n"
                    ));
                }
                text.push_str("    private int value;\n\n");
                for method in 0..20 {
                    text.push_str(&format!(
                        r#"    public int calculate{method}(int amount, int multiplier) {{
        int base = (value + amount) * (multiplier + 1);
        int weight = (amount + value) * (multiplier + 2) + (amount & 255);
        int result = (base + weight) * (multiplier + 3) - (value & 15);
        for (int step = 0; step < 4; step++) {{
            result = (result * 31 + amount * step) ^ (multiplier + step + weight);
        }}
        return (result + base) * (multiplier + value) + (weight & 1023);
    }}
"#
                    ));
                }
                text.push_str("}\n");
                assert_eq!(text.lines().count(), 192);
                (
                    format!("src/main/java/com/example/p{index:03}/Service{index:03}.java"),
                    text,
                )
            })
            .collect();
        let files: Vec<_> = sources
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let input = snapshot(&files);
        assert_eq!(input.documents.len(), 500);
        input
    })
}

fn assert_java_review_maven_projection(paths: &[String], all: bool) {
    let input = java_review_maven_snapshot();
    let data = if all {
        scaled_checkout_projection(input, 1)
    } else {
        references::project(input, paths, 1, &mut || Ok(()))
            .unwrap()
            .data
    };
    let scanned = if all { 500 } else { 1 };
    assert_eq!(data["counts"]["scannedDocuments"], scanned);
    assert_eq!(data["counts"]["mappedSites"], scanned * 3);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert!(data["unresolved"].as_array().unwrap().is_empty());
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["production"].as_array().unwrap().len(), scanned * 3);
    assert_eq!(module_paths(&data).len(), if all { 500 } else { 4 });
    for index in 0..scanned {
        let source = format!("src/main/java/com/example/p{index:03}/Service{index:03}.java");
        let doc = input
            .documents
            .iter()
            .find(|doc| doc.key.path == source)
            .unwrap();
        let owner = doc
            .declarations
            .iter()
            .find(|row| row.kind == "module" && row.ancestors.is_empty())
            .unwrap();
        for offset in 1..=3 {
            let target = (index + offset) % 500;
            let target_path =
                format!("src/main/java/com/example/p{target:03}/Service{target:03}.java");
            let pair = edge(&data, "production", &source, &target_path);
            assert_eq!(pair["count"], 1);
            assert_eq!(pair["evidenceTier"], "syntax");
            assert_eq!(pair["omittedSites"], 0);
            assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
            let site = &pair["sites"][0];
            let spelling = format!("import com.example.p{target:03}.*;");
            assert_eq!(site["spelling"], spelling);
            assert_eq!(site["relationKind"], "import");
            assert_eq!(site["role"], "production");
            assert_eq!(site["ownerSyntaxId"], owner.syntax_id);
            let start = site["range"]["start"].as_u64().unwrap() as usize;
            let end = site["range"]["end"].as_u64().unwrap() as usize;
            assert_eq!(&doc.file.text[start..end], spelling);
        }
    }
    for module in data["modules"].as_array().unwrap() {
        let path = module["identity"]["path"].as_str().unwrap();
        let doc = input
            .documents
            .iter()
            .find(|doc| doc.key.path == path)
            .unwrap();
        let native = doc
            .declarations
            .iter()
            .find(|row| row.kind == "module" && row.ancestors.is_empty())
            .unwrap();
        assert_eq!(module["identity"]["sid"], native.syntax_id);
        assert_eq!(module["revisionId"], *native.revision_id);
        assert_eq!(module["provenanceId"], *native.provenance_id);
        assert_eq!(module["contentHash"], doc.file.hash);
    }
}

#[test]
fn references_java_review_maven_one_file_fits_scaled_work_budget() {
    assert_java_review_maven_projection(
        &["src/main/java/com/example/p000/Service000.java".into()],
        false,
    );
}

#[test]
fn references_java_review_maven_all_files_fit_scaled_work_budget() {
    assert_java_review_maven_projection(&["**".into()], true);
}

#[test]
fn references_java_review_nested_on_demand_collision_keeps_explicit_proof() {
    for explicit_t in [false, true] {
        let source = format!(
            "package app; import pkg.*; import other.Outer.*; import known.Keep; {} class Use {{ T value; }}",
            if explicit_t { "import pkg.T;" } else { "" }
        );
        let input = snapshot(&[
            ("app/Use.java", &source),
            ("pkg/T.java", "package pkg; public class T {}"),
            (
                "other/Outer.java",
                "package other; public class Outer { public static class T {} }",
            ),
            ("known/Keep.java", "package known; public class Keep {}"),
        ]);
        let data = project_java_source(&input, 20);
        assert_eq!(
            has_edge(&data, "app/Use.java", "pkg/T.java"),
            explicit_t,
            "nested and package on-demand imports must not select wildcard-only T: {data}"
        );
        assert!(!has_edge(&data, "app/Use.java", "other/Outer.java"));
        let keep = edge(&data, "production", "app/Use.java", "known/Keep.java");
        assert_eq!(keep["count"], 1);
        assert_eq!(keep["sites"][0]["spelling"], "import known.Keep;");
        if explicit_t {
            let pair = edge(&data, "production", "app/Use.java", "pkg/T.java");
            assert_eq!(pair["count"], 1);
            assert_eq!(pair["sites"][0]["spelling"], "import pkg.T;");
        }
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            1 + usize::from(explicit_t)
        );
        assert_eq!(data["counts"]["scannedDocuments"], 1);
        assert_eq!(data["counts"]["mappedSites"], 1 + usize::from(explicit_t));
        assert_eq!(data["counts"]["unresolvedSites"], 2);
        let unknowns: Vec<_> = data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["site"]["spelling"].as_str().unwrap())
            .collect();
        assert_eq!(unknowns, ["import pkg.*;", "import other.Outer.*;"]);
        assert!(data["tests"].as_array().unwrap().is_empty());
        assert!(data["externalPackages"].as_array().unwrap().is_empty());
        assert_eq!(
            module_paths(&data),
            if explicit_t {
                vec!["app/Use.java", "known/Keep.java", "pkg/T.java"]
            } else {
                vec!["app/Use.java", "known/Keep.java"]
            }
        );
    }
}

#[test]
fn references_javax_jdk_exact_packages_share_the_existing_family_identity() {
    let packages = [
        ("javax.crypto", "Cipher"),
        ("javax.net", "SocketFactory"),
        ("javax.net.ssl", "SSLContext"),
        ("javax.sql", "DataSource"),
        ("javax.xml.parsers", "DocumentBuilder"),
        ("javax.naming", "Context"),
        ("javax.management", "MBeanServer"),
        ("javax.security.auth", "Subject"),
        ("javax.swing", "JButton"),
        ("javax.tools", "JavaCompiler"),
        ("javax.lang.model", "SourceVersion"),
        ("javax.annotation.processing", "Processor"),
    ];
    let mut source = String::from("package app;\n");
    for (package, name) in packages {
        source.push_str(&format!("import {package}.*;\nimport {package}.{name};\n"));
    }
    source.push_str("class Use {\n");
    for (index, (package, name)) in packages.iter().enumerate() {
        source.push_str(&format!("    {package}.{name} field{index};\n"));
    }
    source.push_str("}\n");
    let input = snapshot(&[("app/Use.java", &source)]);
    let data = project_java_source(&input, 50);
    assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
    assert_eq!(data["externalPackages"].as_array().unwrap().len(), 1);
    assert_eq!(data["counts"]["mappedSites"], packages.len() * 3);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    let pair = &data["production"][0];
    assert_eq!(
        pair["target"],
        serde_json::json!({"kind":"externalPackage", "sourceSetId":input.documents[0].key.source_set_id, "language":"java", "package":"javax", "standardLibrary":true})
    );
    assert_eq!(pair["count"], packages.len() * 3);
    assert_eq!(pair["omittedSites"], 0);
    let sites = pair["sites"].as_array().unwrap();
    for (package, name) in packages {
        for spelling in [
            format!("import {package}.*;"),
            format!("import {package}.{name};"),
            format!("{package}.{name}"),
        ] {
            assert!(sites.iter().any(|site| site["spelling"] == spelling));
        }
    }
    let descriptor = &data["externalPackages"][0];
    assert_eq!(descriptor["identity"], pair["target"]);
    assert_eq!(descriptor["ecosystem"], "java");
    for evidence in descriptor["evidence"].as_array().unwrap() {
        assert_eq!(evidence["kind"], "standardLibraryCatalog");
        assert_eq!(evidence["entry"], "javax");
        assert!(!evidence["catalog"].as_str().unwrap().is_empty());
    }
    assert_eq!(module_paths(&data), ["app/Use.java"]);
}

#[test]
fn references_javax_jdk_non_jdk_and_prefix_only_packages_remain_unknown() {
    let packages = [
        "javax.inject",
        "javax.servlet",
        "javax.persistence",
        "javax.ws.rs",
        "javax",
        "javax.security",
        "javax.swing.fake",
        "javax.swingish",
        "javax.net.ssl.fake",
        "javax.xml.bind",
    ];
    let mut source = String::from("package app;\n");
    let mut expected = Vec::new();
    for (index, package) in packages.iter().enumerate() {
        for spelling in [
            format!("import {package}.*;"),
            format!("import {package}.Widget{index};"),
        ] {
            source.push_str(&format!("{spelling}\n"));
            expected.push(spelling);
        }
    }
    source.push_str("class Use {\n");
    for (index, package) in packages.iter().enumerate() {
        let spelling = format!("{package}.Widget{index}");
        source.push_str(&format!("    {spelling} field{index};\n"));
        expected.push(spelling);
    }
    source.push_str("}\n");
    let input = snapshot(&[("app/Use.java", &source)]);
    let data = project_java_source(&input, 50);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], expected.len());
    let actual: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["site"]["spelling"].as_str().unwrap())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(module_paths(&data), ["app/Use.java"]);
}

#[test]
fn references_javax_jdk_native_ownership_and_ambiguity_never_fall_back_to_stdlib() {
    for ambiguous in [false, true] {
        let mut files = vec![
            (
                "app/Use.java",
                "package app; import javax.swing.*; import javax.swing.Local; class Use { javax.swing.Local field; }",
            ),
            (
                "types/Local.java",
                "package javax.swing; public class Local {}",
            ),
        ];
        if ambiguous {
            files.push((
                "other/Local.java",
                "package javax.swing; public class Local {}",
            ));
        }
        let input = snapshot(&files);
        let data = project_java_source(&input, 20);
        assert!(
            data["externalPackages"].as_array().unwrap().is_empty(),
            "{data}"
        );
        assert_eq!(data["counts"]["mappedSites"], if ambiguous { 0 } else { 2 });
        assert_eq!(
            data["counts"]["unresolvedSites"],
            if ambiguous { 3 } else { 1 }
        );
        if ambiguous {
            assert!(data["production"].as_array().unwrap().is_empty());
        } else {
            let pair = edge(&data, "production", "app/Use.java", "types/Local.java");
            assert_eq!(pair["count"], 2);
            assert_eq!(pair["sites"][0]["spelling"], "import javax.swing.Local;");
            assert_eq!(pair["sites"][1]["spelling"], "javax.swing.Local");
        }
    }
    let input = snapshot(&[
        (
            "app/Use.java",
            "package app; import pkg.*; import javax.servlet.*; class Use { Local field; }",
        ),
        ("types/Local.java", "package pkg; public class Local {}"),
    ]);
    let data = project_java_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "app/Use.java", "types/Local.java")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(
        data["unresolved"][0]["site"]["spelling"],
        "import javax.servlet.*;"
    );
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
}

fn project_python_source(input: &Snapshot, limit: usize) -> Value {
    references::project(input, &["use.py".into()], limit, &mut || Ok(()))
        .unwrap()
        .data
}

#[test]
fn references_python_public_top_level_names_share_one_owner_edge() {
    for definition in [
        "def public_name():\n    pass\n",
        "class PublicType:\n    pass\n",
        "VALUE = 1\n",
    ] {
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", definition),
        ]);
        let data = project_python_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.py", "provider.py")["count"],
            1
        );
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "def function():\n    pass\nclass PublicType:\n    def method(self):\n        pass\nVALUE = 1\ndef _private():\n    pass\n",
        ),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    for private_only in [
        "def _private():\n    pass\n",
        "class _Private:\n    def public_method(self):\n        pass\n",
        "def _outer():\n    def public_nested():\n        pass\n",
        "_PRIVATE = 1\n",
    ] {
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", private_only),
        ]);
        let data = project_python_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_literal_all_selects_exact_names_including_private_and_empty() {
    for (selection, expected_owner) in [
        ("['public_name']", Some("public.py")),
        ("['_private']", Some("private.py")),
        ("['public_name', 'public_name']", Some("public.py")),
        ("[]", None),
    ] {
        let provider = format!(
            "from public import public_name\nfrom private import _private\n__all__ = {selection}\n"
        );
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", &provider),
            ("public.py", "def public_name():\n    pass\n"),
            ("private.py", "def _private():\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        match expected_owner {
            Some(owner) => {
                assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
                assert_eq!(edge(&data, "production", "use.py", owner)["count"], 1);
                assert_eq!(data["counts"]["mappedSites"], 1);
                assert_eq!(data["counts"]["unresolvedSites"], 0);
            }
            None => {
                assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
                assert_eq!(data["counts"]["mappedSites"], 0);
                assert_eq!(data["counts"]["unresolvedSites"], 1);
            }
        }
        assert!(!has_edge(&data, "use.py", "provider.py"));
    }
}

#[test]
fn references_python_all_literal_names_do_not_evaluate_expressions_or_mutations() {
    for exports in [
        "__all__ = names\n",
        "__all__ = ('public_name',)\n",
        "__all__ = ['public_' + 'name']\n",
        "__all__ = [f'public_name']\n",
        "__all__ = [*names]\n",
        "__all__ = [name]\n",
        "__all__ = ['public_name']\n__all__ = names\n",
        "__all__ = ['public_name']\n__all__ += names\n",
        "__all__ = ['public_name']\n__all__.append('other')\n",
        "__all__ = ['public_name']\n__all__[0] = 'other'\n",
        "__all__ = ['public_name']\ndef mutate():\n    __all__.append('other')\n",
        "__all__ = ['public_name']\ndef mutate():\n    __all__[0] = 'other'\n",
        "if enabled:\n    __all__ = ['public_name']\n",
        "try:\n    __all__ = ['public_name']\nexcept Exception:\n    pass\n",
    ] {
        let provider = format!("def public_name():\n    pass\n{exports}");
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", &provider),
        ]);
        let data = project_python_source(&input, 20);
        assert!(
            data["production"].as_array().unwrap().is_empty(),
            "{exports}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], 0, "{exports}");
        assert_eq!(data["counts"]["unresolvedSites"], 1, "{exports}");
    }
}

#[test]
fn references_python_all_missing_name_keeps_independent_proved_name() {
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "def good():\n    pass\n__all__ = ['good', 'missing']\n",
        ),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
}

#[test]
fn references_python_literal_all_preserves_string_spelling_not_source_tokens() {
    for exports in [
        "__all__ = [\"public_name\"]\n",
        "__all__ = ['public_name']\n",
        "__all__ = ['public\\x5fname']\n",
        "__all__ = ['public\\u005fname']\n",
        "__all__ = ['public\\U0000005fname']\n",
        "__all__ = ['''public_name''']\n",
        "__all__ = [r'public_name']\n",
    ] {
        let provider = format!("def public_name():\n    pass\n{exports}");
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", &provider),
        ]);
        let data = project_python_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.py", "provider.py")["count"],
            1
        );
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }

    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "def public_name():\n    pass\n__all__ = ['public\\N{LOW LINE}name']\n",
        ),
    ]);
    let data = project_python_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_python_dynamic_namespace_cannot_prove_wildcard_uniqueness() {
    for dynamic in [
        "exec(source)\n",
        "globals()[name] = value\n",
        "def mutate():\n    globals().update({\"public_name\": replacement})\n",
    ] {
        let provider = format!("def public_name():\n    pass\n{dynamic}");
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", &provider),
        ]);
        let data = project_python_source(&input, 20);
        assert!(
            data["production"].as_array().unwrap().is_empty(),
            "{dynamic}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "def good():\n    pass\nif enabled:\n    def maybe():\n        pass\n",
        ),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_python_missing_or_nonunique_native_export_proof_is_not_invented() {
    for duplicate in [false, true] {
        let mut input = snapshot(&[
            ("use.py", "from provider import *\n"),
            (
                "provider.py",
                "def good():\n    pass\ndef uncertain():\n    pass\n",
            ),
        ]);
        let provider = input
            .documents
            .iter_mut()
            .find(|doc| doc.key.path == "provider.py")
            .unwrap();
        let row = provider
            .declarations
            .iter()
            .find(|row| row.name.as_deref() == Some("uncertain"))
            .unwrap()
            .clone();
        if duplicate {
            let mut other = row;
            other.syntax_id = "sid:v1:duplicate-python-export".into();
            provider.declarations.push(other);
        } else {
            provider
                .declarations
                .retain(|row| row.name.as_deref() != Some("uncertain"));
        }
        let data = project_python_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.py", "provider.py")["count"],
            1
        );
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_explicit_local_and_unproved_names_block_matching_star_names() {
    for source in [
        "from provider import *\ndef same():\n    pass\n",
        "def same():\n    pass\nfrom provider import *\n",
        "from provider import *\nfrom missing import original as same\n",
    ] {
        let input = snapshot(&[
            ("use.py", source),
            ("provider.py", "def same():\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        assert!(
            !has_edge(&data, "use.py", "provider.py"),
            "{source}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert!(!data["unresolved"].as_array().unwrap().is_empty());
    }
    let input = snapshot(&[
        (
            "use.py",
            "from provider import *\nfrom other import original as same\n",
        ),
        ("provider.py", "def same():\n    pass\n"),
        ("other.py", "def original():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert!(!has_edge(&data, "use.py", "provider.py"), "{data}");
    assert_eq!(edge(&data, "production", "use.py", "other.py")["count"], 1);
    let input = snapshot(&[
        (
            "use.py",
            "from provider import *\ndef unrelated():\n    same = 1\n",
        ),
        ("provider.py", "def same():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_python_distinct_star_names_collide_without_source_order_precedence() {
    for source in [
        "from left import *\nfrom right import *\n",
        "from right import *\nfrom left import *\n",
    ] {
        let input = snapshot(&[
            ("use.py", source),
            ("left.py", "def same():\n    pass\ndef good():\n    pass\n"),
            ("right.py", "def same():\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
        assert_eq!(edge(&data, "production", "use.py", "left.py")["count"], 1);
        assert!(!has_edge(&data, "use.py", "right.py"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 2);
    }
}

#[test]
fn references_python_external_and_unproved_star_sets_veto_local_wildcard_names() {
    for external in ["json", "not_a_proved_package"] {
        for source in [
            format!("from provider import *\nfrom {external} import *\n"),
            format!("from {external} import *\nfrom provider import *\n"),
        ] {
            let input = snapshot(&[
                ("use.py", &source),
                ("provider.py", "def public_name():\n    pass\n"),
            ]);
            let data = project_python_source(&input, 20);
            assert!(!has_edge(&data, "use.py", "provider.py"), "{data}");
            assert_eq!(data["counts"]["unresolvedSites"], 2);
            if external == "json" {
                let pairs = data["production"].as_array().unwrap();
                assert_eq!(pairs.len(), 1, "{data}");
                assert_eq!(pairs[0]["target"]["kind"], "externalPackage");
                assert_eq!(pairs[0]["target"]["package"], "json");
                assert_eq!(pairs[0]["count"], 1);
                assert_eq!(data["counts"]["mappedSites"], 1);
            } else {
                assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
                assert!(data["externalPackages"].as_array().unwrap().is_empty());
                assert_eq!(data["counts"]["mappedSites"], 0);
            }
        }
    }
}

#[test]
fn references_python_literal_alias_forwarding_uses_original_owner_not_facade() {
    let input = snapshot(&[
        ("use.py", "from pkg import *\n"),
        (
            "pkg/__init__.py",
            "from .model import original as alias\n__all__ = ['alias']\n",
        ),
        ("pkg/model.py", "def original():\n    pass\n"),
        ("unrelated.py", "def unused():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
    assert_eq!(
        edge(&data, "production", "use.py", "pkg/model.py")["count"],
        1
    );
    assert!(!has_edge(&data, "use.py", "pkg/__init__.py"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(
        module_paths(&data),
        ["pkg/__init__.py", "pkg/model.py", "use.py"]
    );
}

#[test]
fn references_python_repeated_routes_deduplicate_original_identity_not_sites() {
    let input = snapshot(&[
        ("use.py", "from left import *\nfrom right import *\n"),
        (
            "left.py",
            "from origin import original as same\n__all__ = ['same']\n",
        ),
        (
            "right.py",
            "from origin import original as same\n__all__ = ['same']\n",
        ),
        ("origin.py", "def original():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
    assert_eq!(edge(&data, "production", "use.py", "origin.py")["count"], 2);
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_python_forwarding_depth_counts_initial_lookup_and_cycles_stay_unknown() {
    for (m2, m4, extra, resolves) in [
        (
            "from m3 import forwarded\n",
            "def forwarded():\n    pass\n",
            None,
            true,
        ),
        (
            "from m3 import forwarded\n",
            "from m5 import forwarded\n",
            Some(("m5.py", "def forwarded():\n    pass\n")),
            false,
        ),
        ("from m1 import forwarded\n", "", None, false),
    ] {
        let mut files = vec![
            ("use.py", "from m1 import *\n"),
            ("m1.py", "def good():\n    pass\nfrom m2 import forwarded\n"),
            ("m2.py", m2),
            ("m3.py", "from m4 import forwarded\n"),
            ("m4.py", m4),
        ];
        if let Some(extra) = extra {
            files.push(extra);
        }
        let input = snapshot(&files);
        let data = project_python_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.py", "m1.py")["count"], 1);
        assert_eq!(has_edge(&data, "use.py", "m4.py"), resolves, "{data}");
        assert!(!has_edge(&data, "use.py", "m2.py"));
        assert!(!has_edge(&data, "use.py", "m3.py"));
        assert!(!has_edge(&data, "use.py", "m5.py"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
    }
}

#[test]
fn references_python_relative_packages_require_every_unique_prefix() {
    let input = snapshot(&[
        ("pkg/__init__.py", ""),
        ("pkg/sub/__init__.py", ""),
        ("pkg/sub/use.py", "from ..model import *\n"),
        ("pkg/model.py", "def public_name():\n    pass\n"),
    ]);
    let data = references::project(&input, &["pkg/sub/use.py".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(
        edge(&data, "production", "pkg/sub/use.py", "pkg/model.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    for files in [
        vec![
            ("use.py", "from provider import *\n"),
            ("provider.py", "def public_name():\n    pass\n"),
            ("provider/__init__.py", "def other():\n    pass\n"),
        ],
        vec![
            ("use.py", "from pkg.model import *\n"),
            ("pkg.py", ""),
            ("pkg/__init__.py", ""),
            ("pkg/model.py", "def public_name():\n    pass\n"),
        ],
        vec![
            ("use.py", "from pkg.sub.model import *\n"),
            ("pkg/__init__.py", ""),
            ("pkg/sub/model.py", "def public_name():\n    pass\n"),
        ],
    ] {
        let input = snapshot(&files);
        let data = project_python_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_missing_package_roots_never_guess_namespaces_sys_path_or_suffixes() {
    for files in [
        vec![
            ("use.py", "from provider import *\n"),
            ("src/provider.py", "def public_name():\n    pass\n"),
        ],
        vec![
            ("use.py", "from provider import *\n"),
            ("other/provider.py", "def public_name():\n    pass\n"),
        ],
        vec![
            ("use.py", "from pkg.model import *\n"),
            ("pkg/model.py", "def public_name():\n    pass\n"),
        ],
    ] {
        let input = snapshot(&files);
        let data = project_python_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
    for import in ["from .model import *\n", "from ..model import *\n"] {
        let input = snapshot(&[
            ("pkg/use.py", import),
            ("pkg/model.py", "def public_name():\n    pass\n"),
        ]);
        let data = references::project(&input, &["pkg/use.py".into()], 20, &mut || Ok(()))
            .unwrap()
            .data;
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_full_catalog_and_source_sets_bound_resolution() {
    let mut input = snapshot(&[
        ("use.py", "from left import *\nfrom right import *\n"),
        ("left.py", "def same():\n    pass\n"),
        ("right.py", "def same():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["scannedDocuments"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 2);
    let separate = snapshot(&[("missing.py", "def public_name():\n    pass\n")]);
    let separate_source_set = separate.documents[0].key.source_set_id.clone();
    assert_ne!(input.documents[0].key.source_set_id, separate_source_set);
    input.documents.extend(separate.documents);
    let mut isolated = snapshot(&[("use.py", "from missing import *\n")]);
    isolated.documents.extend(
        input
            .documents
            .into_iter()
            .filter(|doc| doc.key.source_set_id == separate_source_set),
    );
    let data = project_python_source(&isolated, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_python_fanout_clipping_preserves_counts_roles_ranges_and_native_proof() {
    let mut input = snapshot(&[
        ("use.py", "from facade import *\nfrom facade import *\n"),
        ("tests/test_use.py", "from facade import *\n"),
        ("facade.py", "from left import a\nfrom right import b\n"),
        ("left.py", "def a():\n    pass\n"),
        ("right.py", "def b():\n    pass\n"),
        ("unrelated.py", "from unavailable import *\n"),
    ]);
    let paths = ["use.py".into(), "tests/test_use.py".into()];
    let complete = references::project(&input, &paths, 20, &mut || Ok(()))
        .unwrap()
        .data;
    let clipped = references::project(&input, &paths, 1, &mut || Ok(()))
        .unwrap()
        .data;
    for data in [&complete, &clipped] {
        assert_eq!(data["counts"]["scannedDocuments"], 2);
        assert_eq!(data["counts"]["mappedSites"], 3);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        assert_eq!(data["production"].as_array().unwrap().len(), 2);
        assert_eq!(data["tests"].as_array().unwrap().len(), 2);
        assert_eq!(
            module_paths(data),
            [
                "facade.py",
                "left.py",
                "right.py",
                "tests/test_use.py",
                "use.py"
            ]
        );
        for (section, role, path, count) in [
            ("production", "production", "use.py", 2),
            ("tests", "test", "tests/test_use.py", 1),
        ] {
            let doc = input
                .documents
                .iter()
                .find(|doc| doc.key.path == path)
                .unwrap();
            let owner = doc
                .declarations
                .iter()
                .find(|row| row.kind == "module" && row.ancestors.is_empty())
                .unwrap();
            assert_eq!(serde_json::to_value(owner.role).unwrap(), role);
            for target in ["left.py", "right.py"] {
                let pair = edge(data, section, path, target);
                assert_eq!(pair["count"], count);
                assert_eq!(pair["evidenceTier"], "syntax");
                for site in pair["sites"].as_array().unwrap() {
                    let start = site["range"]["start"].as_u64().unwrap() as usize;
                    let end = site["range"]["end"].as_u64().unwrap() as usize;
                    assert_eq!(
                        &doc.file.text[start..end],
                        site["spelling"].as_str().unwrap()
                    );
                    assert_eq!(site["ownerSyntaxId"], owner.syntax_id);
                    assert_eq!(site["role"], role);
                    assert_eq!(site["relationKind"], "import");
                    assert!(site["callId"].is_null());
                    assert_eq!(
                        site["lines"]["start"],
                        doc.file.text[..start]
                            .bytes()
                            .filter(|byte| *byte == b'\n')
                            .count()
                            + 1
                    );
                }
            }
        }
        for module in data["modules"].as_array().unwrap() {
            let doc = input
                .documents
                .iter()
                .find(|doc| doc.key.path == module["identity"]["path"].as_str().unwrap())
                .unwrap();
            let root = doc
                .declarations
                .iter()
                .find(|row| row.kind == "module" && row.ancestors.is_empty())
                .unwrap();
            assert_eq!(module["identity"]["sid"], root.syntax_id);
            assert_eq!(module["revisionId"], *root.revision_id);
            assert_eq!(module["provenanceId"], *root.provenance_id);
            assert_eq!(module["contentHash"], doc.file.hash);
        }
    }
    assert_eq!(complete["modules"], clipped["modules"]);
    for target in ["left.py", "right.py"] {
        let pair = edge(&clipped, "production", "use.py", target);
        assert_eq!(pair["omittedSites"], 1);
        assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
    }
    input.documents.reverse();
    for doc in &mut input.documents {
        doc.declarations.reverse();
    }
    assert_eq!(
        references::project(&input, &paths, 1, &mut || Ok(()))
            .unwrap()
            .data,
        clipped
    );
}

#[test]
fn references_python_stdlib_catalog_has_nonempty_shipped_evidence_and_unknown_nonmembers() {
    for root in ["json", "pathlib", "sys", "os", "logging", "http", "email"] {
        let source = format!("import {root}\n");
        let input = snapshot(&[("use.py", &source)]);
        let data = project_python_source(&input, 20);
        let descriptors = data["externalPackages"].as_array().unwrap();
        assert_eq!(descriptors.len(), 1, "{data}");
        let descriptor = &descriptors[0];
        assert_eq!(descriptor["identity"]["kind"], "externalPackage");
        assert_eq!(descriptor["identity"]["language"], "python");
        assert_eq!(descriptor["identity"]["package"], root);
        assert_eq!(descriptor["identity"]["standardLibrary"], true);
        assert_eq!(
            descriptor["identity"]["sourceSetId"],
            input.documents[0].key.source_set_id
        );
        assert_eq!(descriptor["ecosystem"], "python");
        let evidence = descriptor["evidence"].as_array().unwrap();
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0]["kind"], "standardLibraryCatalog");
        assert_eq!(evidence[0]["catalog"], "python-standard-library:v2");
        assert_eq!(evidence[0]["entry"], root);
        let pairs = data["production"].as_array().unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0]["target"], descriptor["identity"]);
        assert_eq!(pairs[0]["count"], 1);
        assert_eq!(module_paths(&data), ["use.py"]);
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
    for root in ["requests", "jsonish", "unknown_package"] {
        let source = format!("import {root}\n");
        let input = snapshot(&[("use.py", &source)]);
        let data = project_python_source(&input, 20);
        assert!(
            data["externalPackages"].as_array().unwrap().is_empty(),
            "{data}"
        );
        assert!(data["production"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_local_stdlib_roots_and_ambiguous_prefixes_never_fall_back_external() {
    for root in ["json", "pathlib", "sys"] {
        let source = format!("from {root} import *\n");
        let file = format!("{root}.py");
        let init = format!("{root}/__init__.py");
        for local in [&file, &init] {
            let input = snapshot(&[
                ("use.py", &source),
                (local, "def public_name():\n    pass\n"),
            ]);
            let data = project_python_source(&input, 20);
            assert_eq!(edge(&data, "production", "use.py", local)["count"], 1);
            assert!(
                data["externalPackages"].as_array().unwrap().is_empty(),
                "{data}"
            );
            assert_eq!(data["counts"]["unresolvedSites"], 0);
        }
        let input = snapshot(&[
            ("use.py", &source),
            (&file, "def public_name():\n    pass\n"),
            (&init, "def other():\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        assert!(
            data["externalPackages"].as_array().unwrap().is_empty(),
            "{data}"
        );
        assert!(data["production"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }

    for files in [
        vec![
            ("use.py", "import json.child\n"),
            ("json/child.py", "def public_name():\n    pass\n"),
        ],
        vec![
            ("use.py", "import json.missing\n"),
            ("json/__init__.py", ""),
        ],
    ] {
        let input = snapshot(&files);
        let data = project_python_source(&input, 20);
        assert!(
            data["externalPackages"].as_array().unwrap().is_empty(),
            "{data}"
        );
        assert!(data["production"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_test_only_export_does_not_prove_production_availability() {
    let input = snapshot(&[
        ("use.py", "from tests.provider import *\n"),
        ("tests/__init__.py", ""),
        ("tests/provider.py", "def test_only():\n    pass\n"),
    ]);
    let declaration = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "tests/provider.py")
        .unwrap()
        .declarations
        .iter()
        .find(|row| row.name.as_deref() == Some("test_only"))
        .unwrap();
    assert_eq!(serde_json::to_value(declaration.role).unwrap(), "test");
    let data = project_python_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_python_comments_strings_and_decorated_native_ranges_do_not_invent_exports() {
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "# exec(source)\n_TEXT = 'globals()[name] = value'\ndef public_name():\n    pass\n",
        ),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);

    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        ("provider.py", "@decorator\ndef public_name():\n    pass\n"),
    ]);
    let declaration = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "provider.py")
        .unwrap()
        .declarations
        .iter()
        .find(|row| row.name.as_deref() == Some("public_name"))
        .unwrap();
    assert_eq!(declaration.kind, "function");
    let data = project_python_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_python_shadowing_one_name_preserves_other_final_owners() {
    let input = snapshot(&[
        ("use.py", "from facade import *\ndef same():\n    pass\n"),
        (
            "facade.py",
            "from collision import same\nfrom good import unique\n",
        ),
        ("collision.py", "def same():\n    pass\n"),
        ("good.py", "def unique():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
    assert_eq!(edge(&data, "production", "use.py", "good.py")["count"], 1);
    assert!(!has_edge(&data, "use.py", "collision.py"));
    assert!(!has_edge(&data, "use.py", "facade.py"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_python_explicit_name_is_not_vetoed_by_external_star_uncertainty() {
    let input = snapshot(&[
        (
            "use.py",
            "from provider import *\nfrom json import *\nfrom origin import original as same\n",
        ),
        ("provider.py", "def same():\n    pass\n"),
        ("origin.py", "def original():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert!(!has_edge(&data, "use.py", "provider.py"), "{data}");
    assert_eq!(edge(&data, "production", "use.py", "origin.py")["count"], 1);
    assert_eq!(data["externalPackages"].as_array().unwrap().len(), 1);
    assert_eq!(data["externalPackages"][0]["identity"]["package"], "json");
    assert_eq!(data["production"].as_array().unwrap().len(), 2);
}

#[test]
fn references_python_stdlib_dotted_paths_label_only_the_catalog_root() {
    let input = snapshot(&[(
        "use.py",
        "import json.decoder\nfrom json.decoder import JSONDecoder\n",
    )]);
    let data = project_python_source(&input, 20);
    let descriptors = data["externalPackages"].as_array().unwrap();
    assert_eq!(descriptors.len(), 1, "{data}");
    assert_eq!(descriptors[0]["identity"]["package"], "json");
    let pairs = data["production"].as_array().unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0]["target"], descriptors[0]["identity"]);
    assert_eq!(pairs[0]["count"], 2);
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(module_paths(&data), ["use.py"]);
}

#[test]
fn references_python_chained_assignments_are_not_proved_direct_exports() {
    for provider in ["a = b = 1\n", "a = b = 1\n__all__ = ['a', 'b']\n"] {
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", provider),
        ]);
        let data = project_python_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_dotted_import_binds_root_unless_a_literal_alias_selects_child() {
    for (provider, owner) in [
        ("import pkg.child\n__all__ = ['pkg']\n", "pkg/__init__.py"),
        (
            "import pkg.child as alias\n__all__ = ['alias']\n",
            "pkg/child.py",
        ),
    ] {
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", provider),
            ("pkg/__init__.py", "def package_member():\n    pass\n"),
            ("pkg/child.py", "def child_member():\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
        assert_eq!(edge(&data, "production", "use.py", owner)["count"], 1);
        assert!(!has_edge(&data, "use.py", "provider.py"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "import pkg.child\n__all__ = ['child_member']\n",
        ),
        ("pkg/__init__.py", ""),
        ("pkg/child.py", "def child_member():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_python_prior_simple_name_alias_preserves_original_identity_not_rebound_names() {
    let input = snapshot(&[
        ("use.py", "from provider import *\n"),
        (
            "provider.py",
            "def original():\n    pass\nalias = original\n__all__ = ['alias']\n",
        ),
    ]);
    let provider = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "provider.py")
        .unwrap();
    let original = provider
        .declarations
        .iter()
        .find(|row| row.name.as_deref() == Some("original"))
        .unwrap();
    assert_eq!(original.kind, "function");
    let data = project_python_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.py", "provider.py")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    for (provider, resolves) in [
        (
            "from origin import original\nalias = original\n__all__ = ['alias']\n",
            true,
        ),
        (
            "alias = original\nfrom origin import original\n__all__ = ['alias']\n",
            false,
        ),
        (
            "from origin import original\noriginal = 1\nalias = original\n__all__ = ['alias']\n",
            false,
        ),
        (
            "from origin import original\nalias = original\nalias = 1\n__all__ = ['alias']\n",
            false,
        ),
    ] {
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", provider),
            ("origin.py", "def original():\n    pass\n"),
        ]);
        let original = input
            .documents
            .iter()
            .find(|doc| doc.key.path == "origin.py")
            .unwrap()
            .declarations
            .iter()
            .find(|row| row.name.as_deref() == Some("original"))
            .unwrap();
        assert_eq!(original.kind, "function");
        let data = project_python_source(&input, 20);
        assert_eq!(
            has_edge(&data, "use.py", "origin.py"),
            resolves,
            "{provider}: {data}"
        );
        assert!(
            !has_edge(&data, "use.py", "provider.py"),
            "{provider}: {data}"
        );
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            usize::from(resolves)
        );
        assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        if resolves {
            assert_eq!(edge(&data, "production", "use.py", "origin.py")["count"], 1);
        }
    }
}

#[test]
fn references_python_annotation_requires_a_value_to_prove_an_export() {
    for (provider, resolves) in [("value: int\n", false), ("value: int = 1\n", true)] {
        let input = snapshot(&[
            ("use.py", "from provider import *\n"),
            ("provider.py", provider),
        ]);
        let document = input
            .documents
            .iter()
            .find(|doc| doc.key.path == "provider.py")
            .unwrap();
        if resolves {
            let declaration = document
                .declarations
                .iter()
                .find(|row| row.kind == "variable" && row.name.as_deref() == Some("value"))
                .unwrap();
            assert_eq!(
                &document.file.text[declaration.range.start..declaration.range.end],
                "value: int = 1"
            );
        }
        let data = project_python_source(&input, 20);
        assert_eq!(has_edge(&data, "use.py", "provider.py"), resolves, "{data}");
        assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        if resolves {
            assert_eq!(
                edge(&data, "production", "use.py", "provider.py")["count"],
                1
            );
            let native_module = document
                .declarations
                .iter()
                .find(|row| row.kind == "module" && row.ancestors.is_empty())
                .unwrap();
            let module = data["modules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|module| module["identity"]["path"] == "provider.py")
                .unwrap();
            assert_eq!(module["identity"]["sid"], native_module.syntax_id);
        } else {
            assert!(data["production"].as_array().unwrap().is_empty());
        }
    }
}

#[test]
fn references_python_named_child_fallback_requires_no_competing_package_attribute() {
    for (package, resolves) in [
        ("", true),
        ("import pkg.child as child\n", true),
        ("def child():\n    pass\n", false),
        ("if enabled:\n    child = 1\n", false),
        ("from missing import child\n", false),
        ("exec(source)\n", false),
    ] {
        let input = snapshot(&[
            ("use.py", "from facade import *\n"),
            (
                "facade.py",
                "from pkg import child\ndef good():\n    pass\n__all__ = ['child', 'good']\n",
            ),
            ("pkg/__init__.py", package),
            ("pkg/child.py", "def member():\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.py", "facade.py")["count"], 1);
        assert_eq!(
            has_edge(&data, "use.py", "pkg/child.py"),
            resolves,
            "{package}: {data}"
        );
        assert!(
            !has_edge(&data, "use.py", "pkg/__init__.py"),
            "{package}: {data}"
        );
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            1 + usize::from(resolves)
        );
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        if resolves {
            assert_eq!(
                edge(&data, "production", "use.py", "pkg/child.py")["count"],
                1
            );
        }
    }
}

#[test]
fn references_python_normal_checkout_catalog_and_selected_sources_share_scaled_work_budget() {
    let body = (0..12)
        .map(|index| {
            format!(
                "    subtotal_{index} = {index}\n    for step in range(4):\n        amount = step * 31 + {index}\n        if amount % 2 == 0:\n            subtotal_{index} += amount\n        else:\n            subtotal_{index} -= amount\n    weighted_{index} = subtotal_{index} * ({index} + 1)\n    clipped_{index} = weighted_{index} & 1023\n"
            )
        })
        .collect::<String>();
    let mut files = vec![
        (
            "shared_a.py".to_owned(),
            format!("__all__ = ['alpha']\ndef alpha():\n{body}"),
        ),
        (
            "shared_b.py".to_owned(),
            format!("__all__ = ['beta']\ndef beta():\n{body}"),
        ),
        (
            "shared_c.py".to_owned(),
            format!(
                "from shared_b import beta as gamma\n__all__ = ['gamma']\ndef _ordinary_work():\n{body}"
            ),
        ),
    ];
    for index in 0..497 {
        files.push((
            format!("consumer_{index:03}.py"),
            format!("from shared_a import *\nfrom shared_b import *\nfrom shared_c import *\ndef ordinary_work():\n{body}"),
        ));
    }
    assert_eq!(files.len(), 500);
    assert!(
        files
            .iter()
            .all(|(_, text)| (100..=200).contains(&text.lines().count()))
    );
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let input = snapshot(&borrowed);
    assert_eq!(input.documents.len(), 500);

    let selected = references::project(&input, &["consumer_000.py".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(selected["counts"]["scannedDocuments"], 1);
    assert_eq!(selected["counts"]["mappedSites"], 3);
    assert_eq!(selected["counts"]["unresolvedSites"], 0);
    assert_eq!(selected["production"].as_array().unwrap().len(), 2);
    assert_eq!(
        edge(&selected, "production", "consumer_000.py", "shared_a.py")["count"],
        1
    );
    assert_eq!(
        edge(&selected, "production", "consumer_000.py", "shared_b.py")["count"],
        2
    );
    assert!(!has_edge(&selected, "consumer_000.py", "shared_c.py"));
    assert_eq!(
        module_paths(&selected),
        [
            "consumer_000.py",
            "shared_a.py",
            "shared_b.py",
            "shared_c.py"
        ]
    );
    assert!(selected["tests"].as_array().unwrap().is_empty());
    assert!(selected["externalPackages"].as_array().unwrap().is_empty());

    let complete = scaled_checkout_projection(&input, 20);
    assert_eq!(complete["counts"]["scannedDocuments"], 500);
    assert_eq!(complete["counts"]["mappedSites"], 497 * 3 + 1);
    assert_eq!(complete["counts"]["unresolvedSites"], 0);
    assert_eq!(
        complete["production"].as_array().unwrap().len(),
        497 * 2 + 1
    );
    assert_eq!(module_paths(&complete).len(), 500);
    for index in 0..497 {
        let source = format!("consumer_{index:03}.py");
        assert_eq!(
            edge(&complete, "production", &source, "shared_a.py")["count"],
            1
        );
        assert_eq!(
            edge(&complete, "production", &source, "shared_b.py")["count"],
            2
        );
        assert!(!has_edge(&complete, &source, "shared_c.py"));
    }
    assert_eq!(
        edge(&complete, "production", "shared_c.py", "shared_b.py")["count"],
        1
    );
    assert!(complete["tests"].as_array().unwrap().is_empty());
    assert!(complete["externalPackages"].as_array().unwrap().is_empty());
}

#[test]
fn references_python_review_shared_200_name_facade_fits_full_checkout_budget() {
    let mut files = Vec::new();
    let mut facade = String::new();
    let mut exports = Vec::new();
    for module in 0..20 {
        let mut provider = String::new();
        let mut names = Vec::new();
        for item in 0..10 {
            let name = format!("value_{module:02}_{item:02}");
            provider.push_str(&format!("def {name}():\n    return {item}\n"));
            names.push(name.clone());
            exports.push(format!("'{name}'"));
        }
        facade.push_str(&format!(
            "from .model_{module:02} import {}\n",
            names.join(", ")
        ));
        files.push((format!("models/model_{module:02}.py"), provider));
    }
    facade.push_str(&format!("__all__ = [{}]\n", exports.join(", ")));
    files.push(("models/__init__.py".to_owned(), facade));
    for consumer in 0..480 {
        files.push((
            format!("consumer_{consumer:03}.py"),
            "from models import *\n".to_owned(),
        ));
    }
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let input = snapshot(&borrowed);
    assert_eq!(input.documents.len(), 501);
    let data = references::project(&input, &["**".into()], 1, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(data["counts"]["scannedDocuments"], 501);
    assert_eq!(data["counts"]["mappedSites"], 500);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["production"].as_array().unwrap().len(), 480 * 20 + 20);
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
    let pairs: std::collections::BTreeMap<_, _> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            (
                (
                    pair["source"]["path"].as_str().unwrap().to_owned(),
                    pair["target"]["path"].as_str().unwrap().to_owned(),
                ),
                pair["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(pairs.len(), 480 * 20 + 20);
    for consumer in 0..480 {
        let source = format!("consumer_{consumer:03}.py");
        assert!(!pairs.contains_key(&(source.clone(), "models/__init__.py".to_owned())));
        for module in 0..20 {
            let target = format!("models/model_{module:02}.py");
            assert_eq!(pairs.get(&(source.clone(), target)), Some(&1));
        }
    }
    for module in 0..20 {
        let target = format!("models/model_{module:02}.py");
        assert_eq!(
            pairs.get(&("models/__init__.py".to_owned(), target)),
            Some(&1)
        );
    }
    assert_eq!(module_paths(&data).len(), 501);
}

#[test]
fn references_python_review_later_star_can_invalidate_an_earlier_function_export() {
    for all in ["", "__all__ = ['foo']\n"] {
        for (bindings, resolves) in [
            ("def foo():\n    pass\nfrom other import *\n", false),
            ("from other import *\ndef foo():\n    pass\n", true),
        ] {
            let facade = format!("{bindings}{all}");
            let input = snapshot(&[
                ("use.py", "from facade import *\n"),
                ("facade.py", &facade),
                ("other.py", "def foo():\n    pass\n"),
            ]);
            let data = project_python_source(&input, 20);
            assert_eq!(
                has_edge(&data, "use.py", "facade.py"),
                resolves,
                "{facade}: {data}"
            );
            assert!(!has_edge(&data, "use.py", "other.py"), "{facade}: {data}");
            assert_eq!(
                data["production"].as_array().unwrap().len(),
                usize::from(resolves)
            );
            assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
            assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        }
    }
}

#[test]
fn references_python_review_later_star_can_invalidate_an_earlier_named_import() {
    for all in ["", "__all__ = ['foo']\n"] {
        for (bindings, resolves) in [
            ("from original import foo\nfrom other import *\n", false),
            ("from other import *\nfrom original import foo\n", true),
        ] {
            let facade = format!("{bindings}{all}");
            let input = snapshot(&[
                ("use.py", "from facade import *\n"),
                ("facade.py", &facade),
                ("original.py", "def foo():\n    pass\n"),
                ("other.py", "def foo():\n    pass\n"),
            ]);
            let data = project_python_source(&input, 20);
            assert_eq!(
                has_edge(&data, "use.py", "original.py"),
                resolves,
                "{facade}: {data}"
            );
            assert!(!has_edge(&data, "use.py", "other.py"), "{facade}: {data}");
            assert!(!has_edge(&data, "use.py", "facade.py"));
            assert_eq!(
                data["production"].as_array().unwrap().len(),
                usize::from(resolves)
            );
            assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
            assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        }
    }
}

#[test]
fn references_python_review_later_star_known_exclusion_preserves_earlier_binding() {
    for binding in ["def foo():\n    pass\n", "from original import foo\n"] {
        let facade = format!("{binding}from other import *\n__all__ = ['foo']\n");
        let input = snapshot(&[
            ("use.py", "from facade import *\n"),
            ("facade.py", &facade),
            ("original.py", "def foo():\n    pass\n"),
            (
                "other.py",
                "def foo():\n    pass\ndef safe():\n    pass\n__all__ = ['safe']\n",
            ),
        ]);
        let data = project_python_source(&input, 20);
        let target = if binding.starts_with("def ") {
            "facade.py"
        } else {
            "original.py"
        };
        assert_eq!(edge(&data, "production", "use.py", target)["count"], 1);
        assert_eq!(data["production"].as_array().unwrap().len(), 1, "{data}");
        assert!(!has_edge(&data, "use.py", "other.py"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
}

#[test]
fn references_python_review_implicit_child_module_name_blocks_earlier_star_collision() {
    let input = snapshot(&[
        ("use.py", "from earlier import *\nfrom pkg import *\n"),
        ("earlier.py", "def sub():\n    pass\n"),
        ("pkg/__init__.py", "from .sub import helper\n"),
        ("pkg/sub.py", "def helper():\n    pass\n"),
    ]);
    let data = project_python_source(&input, 20);
    assert!(!has_edge(&data, "use.py", "earlier.py"), "{data}");
    assert!(!has_edge(&data, "use.py", "pkg/__init__.py"));
    assert_eq!(
        edge(&data, "production", "use.py", "pkg/sub.py")["count"],
        1
    );
    assert_eq!(data["production"].as_array().unwrap().len(), 1);
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 2);
}

#[test]
fn references_python_review_type_alias_is_an_unknown_binding_not_a_star_fallback() {
    for facade in [
        "from original import *\ntype X = int\n",
        "type X = int\nfrom original import *\n",
    ] {
        let input = snapshot(&[
            ("use.py", "from facade import *\n"),
            ("facade.py", facade),
            ("original.py", "class X:\n    pass\n"),
        ]);
        let data = project_python_source(&input, 20);
        assert!(
            data["production"].as_array().unwrap().is_empty(),
            "{facade}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

#[test]
fn references_python_review_simple_alias_cannot_bypass_later_star_uncertainty() {
    for (facade, other, resolves) in [
        (
            "from original import foo\nalias = foo\nfrom other import *\n__all__ = ['alias']\n",
            "def alias():\n    pass\n",
            false,
        ),
        (
            "from original import foo\nfrom other import *\nalias = foo\n__all__ = ['alias']\n",
            "def foo():\n    pass\n",
            false,
        ),
        (
            "from original import foo\nalias = foo\nfrom other import *\n__all__ = ['alias']\n",
            "def alias():\n    pass\ndef safe():\n    pass\n__all__ = ['safe']\n",
            true,
        ),
    ] {
        let input = snapshot(&[
            ("use.py", "from facade import *\n"),
            ("facade.py", facade),
            ("original.py", "def foo():\n    pass\n"),
            ("other.py", other),
        ]);
        let data = project_python_source(&input, 20);
        assert_eq!(
            has_edge(&data, "use.py", "original.py"),
            resolves,
            "{facade}: {data}"
        );
        assert!(!has_edge(&data, "use.py", "facade.py"));
        assert!(!has_edge(&data, "use.py", "other.py"));
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            usize::from(resolves)
        );
        assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        if resolves {
            assert_eq!(
                edge(&data, "production", "use.py", "original.py")["count"],
                1
            );
        }
    }
}

#[test]
fn references_python_declared_distributions_do_not_prove_import_names() {
    use trellis::references::external::ManifestInput;
    for (path, manifest, root) in [
        ("requirements.txt", "requests==2.32.0\n", "requests"),
        (
            "requirements.txt",
            "some-distribution==1\n",
            "some_distribution",
        ),
        (
            "pyproject.toml",
            "[project]\nname = 'app'\nversion = '1'\ndependencies = ['requests>=2']\n",
            "requests",
        ),
        (
            "pyproject.toml",
            "[project\ndependencies = ???\n",
            "requests",
        ),
    ] {
        let source = format!("import {root}\n");
        let mut input = snapshot(&[("use.py", &source)]);
        input.manifests.push(ManifestInput {
            source_set_id: input.documents[0].key.source_set_id.clone(),
            native_revision_id: input.documents[0].declarations[0].revision_id.to_string(),
            dependency_hash: "captured-python-dependencies".into(),
            path: path.into(),
            content_hash: Some(hex::encode(Sha256::digest(manifest.as_bytes()))),
            bytes: Some(manifest.as_bytes().to_vec()),
        });
        let data = project_python_source(&input, 20);
        assert!(
            data["externalPackages"].as_array().unwrap().is_empty(),
            "{data}"
        );
        assert!(data["production"].as_array().unwrap().is_empty());
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
}

fn project_javascript_source(input: &Snapshot, limit: usize) -> Value {
    references::project(input, &["use.js".into()], limit, &mut || Ok(()))
        .unwrap()
        .data
}

fn assert_javascript_native_modules(input: &Snapshot, data: &Value) {
    for module in data["modules"].as_array().unwrap() {
        let document = input
            .documents
            .iter()
            .find(|document| module["identity"]["path"] == document.key.path)
            .unwrap();
        let native = document
            .declarations
            .iter()
            .find(|row| row.kind == "module" && row.ancestors.is_empty())
            .unwrap();
        assert_eq!(module["identity"]["sid"], native.syntax_id);
        assert_eq!(
            module["identity"]["sourceSetId"],
            document.key.source_set_id
        );
        assert_eq!(module["revisionId"], *native.revision_id);
        assert_eq!(module["contentHash"], document.file.hash);
        assert_eq!(module["provenanceId"], *native.provenance_id);
    }
}

#[test]
fn references_javascript_native_declarations_join_inner_ranges_and_export_lists() {
    let declarations = [
        ("function", "value", "function value() {}"),
        ("function", "generator", "function* generator() {}"),
        ("type", "Thing", "class Thing { #private; method() {} }"),
        ("variable", "first", "first = 1"),
        ("variable", "second", "second = 2"),
        ("variable", "uninitialized", "uninitialized"),
    ];
    for (kind, name, inner) in declarations {
        let provider = match name {
            "first" | "second" => "export const first = 1, second = 2;".to_owned(),
            "uninitialized" => "export let uninitialized;".to_owned(),
            _ => format!("export {inner}"),
        };
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", &provider),
        ]);
        let document = input
            .documents
            .iter()
            .find(|doc| doc.key.path == "provider.js")
            .unwrap();
        let row = document
            .declarations
            .iter()
            .find(|row| row.name.as_deref() == Some(name))
            .unwrap();
        assert_eq!(row.kind, kind);
        assert_eq!(&document.file.text[row.range.start..row.range.end], inner);
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.js", "provider.js")["count"],
            1
        );
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        assert_javascript_native_modules(&input, &data);
        let mut missing = input;
        missing
            .documents
            .iter_mut()
            .find(|doc| doc.key.path == "provider.js")
            .unwrap()
            .declarations
            .retain(|row| row.kind == "module");
        let unknown = project_javascript_source(&missing, 20);
        assert!(
            unknown["production"].as_array().unwrap().is_empty(),
            "{kind}: {unknown}"
        );
        assert_eq!(unknown["counts"]["unresolvedSites"], 1);
    }
    for provider in [
        "const original = 1; export { original as visible };",
        "export { later as visible }; function later() {}",
    ] {
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.js", "provider.js")["count"],
            1
        );
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
}

#[test]
fn references_javascript_default_and_private_bindings_do_not_leak_through_stars() {
    for provider in [
        "export default function Hidden() {}",
        "function privateLocal() { const inner = 1; } class Private { #secret; method() {} }",
    ] {
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["mappedSites"], 0);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(
            data["unresolved"][0]["site"]["spelling"],
            "export * from './provider.js';"
        );
    }
    let input = snapshot(&[
        ("use.js", "export * from './facade.js';"),
        (
            "facade.js",
            "export { default as visible } from './provider.js';",
        ),
        ("provider.js", "export default function Original() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.js", "provider.js")["count"],
        1
    );
    assert!(!has_edge(&data, "use.js", "facade.js"));
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    for provider in ["export default function () {}", "export default 1;"] {
        let input = snapshot(&[
            ("use.js", "export * from './facade.js';"),
            (
                "facade.js",
                "export { default as visible } from './provider.js';",
            ),
            ("provider.js", provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
    let input = snapshot(&[
        ("use.js", "export * from './facade.js';"),
        (
            "facade.js",
            "export * from './hidden.js'; export * from './visible.js';",
        ),
        ("hidden.js", "export default function Hidden() {}"),
        ("visible.js", "export function visible() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert!(has_edge(&data, "use.js", "visible.js"));
    assert!(!has_edge(&data, "use.js", "hidden.js"));
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_javascript_aliases_keep_original_identity_and_require_stable_bindings() {
    for facade in [
        "export { original as visible } from './origin.js';",
        "import { original as local } from './origin.js'; export { local as visible };",
        "import Original from './origin.js'; export { Original as visible };",
    ] {
        let mut input = snapshot(&[
            ("use.js", "export * from './facade.js';"),
            ("facade.js", facade),
            (
                "origin.js",
                "export default function original() {} export { original };",
            ),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.js", "origin.js")["count"], 1);
        assert!(!has_edge(&data, "use.js", "facade.js"));
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        if facade.contains("as local") {
            let document = input
                .documents
                .iter()
                .find(|doc| doc.key.path == "facade.js")
                .unwrap();
            assert!(
                document
                    .declarations
                    .iter()
                    .any(|row| row.kind == "alias" && row.name.as_deref() == Some("local"))
            );
        }
        input
            .documents
            .iter_mut()
            .find(|doc| doc.key.path == "origin.js")
            .unwrap()
            .declarations
            .retain(|row| row.name.as_deref() != Some("original"));
        let missing = project_javascript_source(&input, 20);
        assert!(
            missing["production"].as_array().unwrap().is_empty(),
            "{facade}: {missing}"
        );
        assert_eq!(missing["counts"]["unresolvedSites"], 1);
    }
    for (provider, resolves) in [
        (
            "function original() {} const alias = original; export { alias };",
            true,
        ),
        (
            "function original() {} const alias = original; function inner() { let alias = 0; alias = 1; } export { alias };",
            true,
        ),
        (
            "const alias = original; function original() {} export { alias };",
            false,
        ),
        (
            "function original() {} let alias = original; alias = replacement; export { alias };",
            false,
        ),
        ("const alias = object.member; export { alias };", false),
        ("const { alias } = object; export { alias };", false),
    ] {
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            has_edge(&data, "use.js", "provider.js"),
            resolves,
            "{provider}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
    }
    let mut input = snapshot(&[
        ("use.js", "export * from './provider.js';"),
        (
            "provider.js",
            r"function \u006friginal() {} const alias = original; export { alias as visible };",
        ),
    ]);
    let provider = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "provider.js")
        .unwrap();
    let original = provider
        .declarations
        .iter()
        .find(|row| row.kind == "function")
        .unwrap();
    assert_eq!(
        &provider.file.text[original.range.start..original.range.end],
        r"function \u006friginal() {}"
    );
    let data = project_javascript_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.js", "provider.js")["count"],
        1
    );
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    input
        .documents
        .iter_mut()
        .find(|doc| doc.key.path == "provider.js")
        .unwrap()
        .declarations
        .retain(|row| row.kind != "function");
    let missing = project_javascript_source(&input, 20);
    assert!(
        missing["production"].as_array().unwrap().is_empty(),
        "{missing}"
    );
    assert_eq!(missing["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_javascript_explicit_exports_shadow_but_unexported_locals_do_not() {
    for (prefix, shadows) in [
        ("export function same() {}", true),
        ("function same() {} export { same };", true),
        ("function same() {}", false),
        ("const same = 1;", false),
    ] {
        for source in [
            format!("{prefix}\nexport * from './provider.js';"),
            format!("export * from './provider.js';\n{prefix}"),
        ] {
            let input = snapshot(&[
                ("use.js", &source),
                ("provider.js", "export function same() {}"),
            ]);
            let data = project_javascript_source(&input, 20);
            assert_eq!(
                has_edge(&data, "use.js", "provider.js"),
                !shadows,
                "{source}: {data}"
            );
            assert_eq!(data["counts"]["mappedSites"], usize::from(!shadows));
        }
    }
    let input = snapshot(&[
        ("use.js", "export * from './facade.js';"),
        (
            "facade.js",
            "const same = object.member; export { same }; export * from './provider.js';",
        ),
        (
            "provider.js",
            "export function same() {} export function good() {}",
        ),
    ]);
    let data = project_javascript_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.js", "provider.js")["count"],
        1
    );
    assert!(!has_edge(&data, "use.js", "facade.js"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_javascript_star_collisions_compare_declaration_identity_not_owner_file() {
    for right in [
        "export { first as same } from './origin.js';",
        "export { second as same } from './origin.js';",
    ] {
        for source in [
            "export * from './left.js'; export * from './right.js';",
            "export * from './right.js'; export * from './left.js';",
        ] {
            let input = snapshot(&[
                ("use.js", source),
                ("left.js", "export { first as same } from './origin.js';"),
                ("right.js", right),
                (
                    "origin.js",
                    "export function first() {} export function second() {}",
                ),
            ]);
            let rows: Vec<_> = input
                .documents
                .iter()
                .find(|doc| doc.key.path == "origin.js")
                .unwrap()
                .declarations
                .iter()
                .filter(|row| row.kind == "function")
                .collect();
            assert_eq!(rows.len(), 2);
            assert_ne!(rows[0].syntax_id, rows[1].syntax_id);
            let same = right.contains("first");
            let data = project_javascript_source(&input, 20);
            assert_eq!(
                has_edge(&data, "use.js", "origin.js"),
                same,
                "{right}: {data}"
            );
            assert_eq!(data["counts"]["mappedSites"], if same { 2 } else { 0 });
            assert_eq!(data["counts"]["unresolvedSites"], if same { 0 } else { 2 });
            if same {
                assert_eq!(edge(&data, "production", "use.js", "origin.js")["count"], 2);
            }
        }
    }
    for source in [
        "export * from './left.js'; export * from './right.js';",
        "export * from './right.js'; export * from './left.js';",
    ] {
        let input = snapshot(&[
            ("use.js", source),
            (
                "left.js",
                "export function same() {} export function good() {}",
            ),
            ("right.js", "export function same() {}"),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.js", "left.js")["count"], 1);
        assert!(!has_edge(&data, "use.js", "right.js"));
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 2);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn references_javascript_missing_and_duplicate_native_rows_leave_partial_unknowns() {
    for duplicate in [false, true] {
        let mut input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            (
                "provider.js",
                "export function good() {} export function uncertain() {}",
            ),
        ]);
        let provider = input
            .documents
            .iter_mut()
            .find(|doc| doc.key.path == "provider.js")
            .unwrap();
        let row = provider
            .declarations
            .iter()
            .find(|row| row.name.as_deref() == Some("uncertain"))
            .unwrap()
            .clone();
        if duplicate {
            provider.declarations.push(row);
        } else {
            provider
                .declarations
                .retain(|row| row.name.as_deref() != Some("uncertain"));
        }
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.js", "provider.js")["count"],
            1
        );
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        assert_eq!(data["unresolved"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn references_javascript_source_filter_preserves_module_competitors_and_source_sets() {
    for competitor in ["provider.mjs", "provider.cjs", "provider/index.js"] {
        let input = snapshot(&[
            ("use.js", "export * from './provider';"),
            ("provider.js", "export function original() {}"),
            (competitor, "export function competitor() {}"),
        ]);
        let data = project_javascript_source(&input, 20);
        assert!(
            data["production"].as_array().unwrap().is_empty(),
            "{competitor}: {data}"
        );
        assert_eq!(data["counts"]["scannedDocuments"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
    let input = snapshot(&[
        ("use.js", "export * from './provider.js';"),
        ("provider.js", "export function original() {}"),
        ("provider.mjs", "export function competitor() {}"),
        ("provider.cjs", "export function competitor() {}"),
        ("provider/index.js", "export function competitor() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.js", "provider.js")["count"],
        1
    );
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    for specifier in ["./missing.js", "../provider.js", ".not-relative"] {
        let source = format!("export * from '{specifier}';");
        let input = snapshot(&[
            ("use.js", &source),
            ("provider.js", "export function original() {}"),
        ]);
        let data = project_javascript_source(&input, 20);
        assert!(
            data["production"].as_array().unwrap().is_empty(),
            "{specifier}: {data}"
        );
        assert_eq!(data["counts"]["unresolvedSites"], 1);
    }
    let mut input = snapshot(&[("use.js", "export * from './provider.js';")]);
    let separate = snapshot(&[("provider.js", "export function original() {}")]);
    assert_ne!(
        input.documents[0].key.source_set_id,
        separate.documents[0].key.source_set_id
    );
    input.documents.extend(separate.documents);
    let data = project_javascript_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_javascript_forwarding_counts_initial_edge_and_detects_short_cycles() {
    for (m2, m4, extra, resolves) in [
        (
            "export { forwarded } from './m3.js';",
            "export function forwarded() {}",
            None,
            true,
        ),
        (
            "export { forwarded } from './m3.js';",
            "export { forwarded } from './m5.js';",
            Some(("m5.js", "export function forwarded() {}")),
            false,
        ),
        ("export { forwarded } from './m1.js';", "", None, false),
    ] {
        let mut files = vec![
            ("use.js", "export * from './m1.js';"),
            (
                "m1.js",
                "export function good() {} export { forwarded } from './m2.js';",
            ),
            ("m2.js", m2),
            ("m3.js", "export { forwarded } from './m4.js';"),
            ("m4.js", m4),
        ];
        if let Some(extra) = extra {
            files.push(extra);
        }
        let input = snapshot(&files);
        let data = project_javascript_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.js", "m1.js")["count"], 1);
        assert_eq!(has_edge(&data, "use.js", "m4.js"), resolves, "{data}");
        for intermediate in ["m2.js", "m3.js", "m5.js"] {
            assert!(!has_edge(&data, "use.js", intermediate));
        }
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
    }
}

#[test]
fn references_javascript_followed_hazards_do_not_poison_unrelated_modules() {
    for hazard in [
        "module.exports = object;",
        "exports[name] = object;",
        "Object.assign(exports, object);",
    ] {
        let provider = format!("export function good() {{}} {hazard}");
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", &provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert!(
            data["production"].as_array().unwrap().is_empty(),
            "{hazard}: {data}"
        );
        assert_eq!(data["counts"]["unresolvedSites"], 1);
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", "export function good() {}"),
            ("unrelated.js", &provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.js", "provider.js")["count"],
            1
        );
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        assert!(!module_paths(&data).contains(&"unrelated.js"));
    }
    let input = snapshot(&[
        ("use.js", "export * from './facade.js';"),
        (
            "facade.js",
            "export * as ns from './other.js'; export * from './provider.js';",
        ),
        (
            "provider.js",
            "export function ns() {} export function good() {}",
        ),
        ("other.js", "export function member() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert_eq!(
        edge(&data, "production", "use.js", "provider.js")["count"],
        1
    );
    assert!(!has_edge(&data, "use.js", "other.js"));
    assert!(!has_edge(&data, "use.js", "facade.js"));
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
    let input = snapshot(&[
        (
            "use.js",
            "// export * from './decoy.js';\nconst text = \"export * from './decoy.js';\";\nrequire('./decoy.js'); import('./decoy.js');",
        ),
        ("decoy.js", "export function hidden() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    // Only the two literal dynamic calls reach decoy.js (#1264): the commented and quoted
    // star re-exports are no sources.
    assert_eq!(
        edge(&data, "production", "use.js", "decoy.js")["count"],
        2,
        "{data}"
    );
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    let decoy = edge(&data, "production", "use.js", "decoy.js");
    let spellings: Vec<_> = decoy["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["spelling"].as_str().unwrap())
        .collect();
    assert!(
        spellings
            .iter()
            .any(|spelling| spelling.starts_with("require("))
    );
    assert!(
        spellings
            .iter()
            .any(|spelling| spelling.starts_with("import("))
    );
}

#[test]
fn references_javascript_explicit_module_sites_survive_missing_members() {
    let input = snapshot(&[
        (
            "use.js",
            "import { missing as alias } from './provider.js'; export { missing as named } from './provider.js'; export * from './facade.js';",
        ),
        (
            "facade.js",
            "import { missing as alias } from './provider.js'; export { alias };",
        ),
        ("provider.js", "export function other() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    let pair = edge(&data, "production", "use.js", "provider.js");
    assert_eq!(pair["count"], 2);
    assert!(
        pair["sites"]
            .as_array()
            .unwrap()
            .iter()
            .all(|site| site["spelling"] == "'./provider.js'")
    );
    assert!(!has_edge(&data, "use.js", "facade.js"));
    assert_eq!(data["counts"]["mappedSites"], 2);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_javascript_fanout_clipping_preserves_native_proof_roles_and_order() {
    let source = "export * from './facade.js';\nexport * from './facade.js';\n";
    let mut input = snapshot(&[
        ("use.js", source),
        ("tests/use.js", "export * from '../facade.js';"),
        (
            "facade.js",
            "export { a } from './left.js'; export { b } from './right.js';",
        ),
        ("left.js", "export function a() {}"),
        ("right.js", "export function b() {}"),
        ("unrelated.js", "export * from './missing.js';"),
    ]);
    let paths = ["use.js".into(), "tests/use.js".into()];
    let complete = references::project(&input, &paths, 20, &mut || Ok(()))
        .unwrap()
        .data;
    let clipped = references::project(&input, &paths, 1, &mut || Ok(()))
        .unwrap()
        .data;
    for data in [&complete, &clipped] {
        assert_eq!(data["counts"]["scannedDocuments"], 2);
        assert_eq!(data["counts"]["mappedSites"], 3);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        assert_eq!(data["production"].as_array().unwrap().len(), 2);
        assert_eq!(data["tests"].as_array().unwrap().len(), 2);
        assert_eq!(
            module_paths(data),
            ["facade.js", "left.js", "right.js", "tests/use.js", "use.js"]
        );
        assert_javascript_native_modules(&input, data);
        for (section, role, path, count) in [
            ("production", "production", "use.js", 2),
            ("tests", "test", "tests/use.js", 1),
        ] {
            let document = input
                .documents
                .iter()
                .find(|doc| doc.key.path == path)
                .unwrap();
            let owner = document
                .declarations
                .iter()
                .find(|row| row.kind == "module" && row.ancestors.is_empty())
                .unwrap();
            assert_eq!(serde_json::to_value(owner.role).unwrap(), role);
            for target in ["left.js", "right.js"] {
                let pair = edge(data, section, path, target);
                assert_eq!(pair["count"], count);
                for site in pair["sites"].as_array().unwrap() {
                    let start = site["range"]["start"].as_u64().unwrap() as usize;
                    let end = site["range"]["end"].as_u64().unwrap() as usize;
                    assert_eq!(
                        &document.file.text[start..end],
                        site["spelling"].as_str().unwrap()
                    );
                    assert_eq!(site["ownerSyntaxId"], owner.syntax_id);
                    assert_eq!(site["role"], role);
                    assert_eq!(site["relationKind"], "import");
                    assert!(site["callId"].is_null());
                    assert_eq!(
                        site["lines"]["start"],
                        document.file.text[..start]
                            .bytes()
                            .filter(|byte| *byte == b'\n')
                            .count()
                            + 1
                    );
                }
            }
        }
    }
    assert_eq!(complete["modules"], clipped["modules"]);
    for target in ["left.js", "right.js"] {
        let pair = edge(&clipped, "production", "use.js", target);
        assert_eq!(pair["omittedSites"], 1);
        assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
        assert_eq!(pair["sites"][0]["range"]["start"], 0);
        assert_eq!(
            pair["sites"][0]["range"]["end"],
            source.lines().next().unwrap().len()
        );
    }
    input.documents.reverse();
    for document in &mut input.documents {
        document.declarations.reverse();
    }
    assert_eq!(
        references::project(&input, &paths, 1, &mut || Ok(()))
            .unwrap()
            .data,
        clipped
    );
}

#[test]
fn references_javascript_test_only_export_is_not_unconditional_production_proof() {
    let input = snapshot(&[
        ("use.js", "export * from './tests/provider.js';"),
        ("tests/provider.js", "export function testOnly() {}"),
    ]);
    let native = input
        .documents
        .iter()
        .find(|doc| doc.key.path == "tests/provider.js")
        .unwrap()
        .declarations
        .iter()
        .find(|row| row.name.as_deref() == Some("testOnly"))
        .unwrap();
    assert_eq!(serde_json::to_value(native.role).unwrap(), "test");
    let data = project_javascript_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

fn snapshot_javascript_manifest(files: &[(&str, &str)], manifest: &str) -> Snapshot {
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files
        .iter()
        .copied()
        .chain(std::iter::once(("package.json", manifest)))
    {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &IndexOptions::new(root.path().to_owned()),
        &identity.record_id,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let manifest_path = std::fs::canonicalize(root.path())
        .unwrap()
        .join("package.json");
    let bytes = capture.bytes(&manifest_path).unwrap().to_vec();
    assert_eq!(bytes, manifest.as_bytes());
    let manifest = references::external::ManifestInput {
        source_set_id: native.revision.source_set_id.clone(),
        native_revision_id: native.revision.id.clone(),
        dependency_hash: native.revision.dependency_hash.clone(),
        path: "package.json".into(),
        content_hash: Some(hex::encode(Sha256::digest(&bytes))),
        bytes: Some(bytes),
    };
    let documents = graph
        .files
        .into_iter()
        .map(|file| {
            let key = native
                .revision
                .documents
                .iter()
                .find(|doc| doc.key.path == file.path)
                .unwrap()
                .key
                .clone();
            DocumentInput {
                semantic: Default::default(),
                declarations: native
                    .declarations
                    .iter()
                    .filter(|row| *row.document == key)
                    .cloned()
                    .collect(),
                calls: native
                    .calls
                    .iter()
                    .filter(|row| *row.document == key)
                    .cloned()
                    .collect(),
                key,
                file,
            }
        })
        .collect();
    Snapshot {
        pin: IndexPin {
            index_generation: uuid::Uuid::new_v4(),
            index_revision: 7,
        },
        documents,
        manifests: vec![manifest],
        root_tsconfig: None,
        specifiers: Default::default(),
        evidence_gaps: Default::default(),
        unparsed: Default::default(),
    }
}

/// #1088: one identity declared by two manifests. A read selecting one importer carries only
/// the manifest that labelled its edge, on the cached and the direct path alike.
#[test]
fn a_scoped_read_carries_only_the_selected_importers_manifest_evidence() {
    const TOOLS: &str = r#"{"dependencies":{"widget":"2.0.0"}}"#;
    let mut input = snapshot_javascript_manifest(
        &[
            ("app.js", "import 'widget';\n"),
            ("tools/package.json", TOOLS),
            ("tools/build.js", "import 'widget';\n"),
        ],
        r#"{"dependencies":{"widget":"1.0.0"}}"#,
    );
    let root = input.manifests[0].clone();
    input.manifests.push(references::external::ManifestInput {
        path: "tools/package.json".into(),
        content_hash: Some(hex::encode(Sha256::digest(TOOLS.as_bytes()))),
        bytes: Some(TOOLS.as_bytes().to_vec()),
        ..root
    });
    let evidence = |data: &Value| -> Vec<String> {
        let widget = data["externalPackages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["identity"]["package"] == "widget")
            .unwrap();
        widget["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{}@{}",
                    e["path"].as_str().unwrap(),
                    e["versionConstraint"].as_str().unwrap()
                )
            })
            .collect()
    };
    let sources = |data: &Value| -> Vec<String> {
        data["production"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["target"]["kind"] == "externalPackage")
            .map(|edge| edge["source"]["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let base = references::resolve_all(&input, &mut || Ok(())).unwrap();
    for (paths, edges, expected) in [
        (
            vec!["app.js".to_owned()],
            vec!["app.js"],
            vec!["package.json@1.0.0"],
        ),
        (
            vec!["tools/build.js".to_owned()],
            vec!["tools/build.js"],
            vec!["tools/package.json@2.0.0"],
        ),
        (
            Vec::new(),
            vec!["app.js", "tools/build.js"],
            vec!["package.json@1.0.0", "tools/package.json@2.0.0"],
        ),
    ] {
        let direct = references::project_where(&input, &paths, None, None, &[], 20, &mut || Ok(()))
            .unwrap()
            .data;
        let cached = base
            .select_where(&paths, None, None, &[], 20, &mut || Ok(()))
            .unwrap()
            .data;
        for data in [&direct, &cached] {
            assert_eq!(sources(data), edges, "{paths:?}");
            assert_eq!(evidence(data), expected, "{paths:?}");
        }
        assert_eq!(direct, cached, "{paths:?}");
    }
}

#[test]
fn references_javascript_external_stars_veto_native_names_in_both_orders_but_explicit_settles() {
    for (specifier, package, stdlib) in [
        ("fixture-package", Some("fixture-package"), false),
        ("node:fs", Some("fs"), true),
        ("unknown-package", None, false),
    ] {
        for external_first in [false, true] {
            let local = "export * from './provider.js';";
            let external = format!("export * from '{specifier}';");
            let source = if external_first {
                format!("{external}\n{local}")
            } else {
                format!("{local}\n{external}")
            };
            let settled = format!("{source}\nexport {{ value }} from './provider.js';");
            let input = snapshot_javascript_manifest(
                &[
                    ("use.js", &source),
                    ("probe.js", "export * from './settled.js';"),
                    ("settled.js", &settled),
                    ("provider.js", "export function value() {}"),
                ],
                r#"{"dependencies":{"fixture-package":"^1.2.3"}}"#,
            );
            let paths = ["use.js".into(), "probe.js".into()];
            let data = references::project(&input, &paths, 20, &mut || Ok(()))
                .unwrap()
                .data;
            assert!(
                !has_edge(&data, "use.js", "provider.js"),
                "{source}: {data}"
            );
            assert_eq!(
                edge(&data, "production", "probe.js", "provider.js")["count"],
                1
            );
            assert!(!has_edge(&data, "probe.js", "settled.js"));
            assert_eq!(
                data["counts"]["mappedSites"],
                1 + usize::from(package.is_some())
            );
            assert_eq!(data["counts"]["unresolvedSites"], 3);
            assert_eq!(
                data["unresolved"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["source"]["path"] == "use.js")
                    .count(),
                2
            );
            let packages = data["externalPackages"].as_array().unwrap();
            assert_eq!(packages.len(), usize::from(package.is_some()));
            if let Some(package) = package {
                let pairs: Vec<_> = data["production"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|pair| pair["target"]["kind"] == "externalPackage")
                    .collect();
                assert_eq!(pairs.len(), 1);
                let pair = pairs[0];
                assert_eq!(pair["source"]["path"], "use.js");
                assert_eq!(pair["target"]["package"], package);
                assert_eq!(pair["target"]["standardLibrary"], stdlib);
                assert!(pair["target"].get("sid").is_none());
                assert!(pair["target"].get("path").is_none());
                assert_eq!(pair["count"], 1);
                assert_eq!(pair["sites"][0]["spelling"], external);
                assert_eq!(packages[0]["identity"], pair["target"]);
                if !stdlib {
                    let retained = &input.manifests[0];
                    let evidence = &packages[0]["evidence"][0];
                    assert_eq!(evidence["nativeRevisionId"], retained.native_revision_id);
                    assert_eq!(evidence["dependencyHash"], retained.dependency_hash);
                    assert_eq!(
                        evidence["contentHash"],
                        retained.content_hash.as_deref().unwrap()
                    );
                    assert_eq!(evidence["path"], retained.path);
                }
            }
            assert!(!module_paths(&data).contains(&"package.json"));
            assert_javascript_native_modules(&input, &data);
        }
    }
}

#[test]
fn references_javascript_normal_checkout_selected_and_all_sources_share_scaled_budget() {
    let statements = (0..14)
        .map(|index| {
            format!(
                "    for (let step = 0; step < 4; step++) {{\n        const amount = step * 31 + {index};\n        if ((amount & 1) === 0) {{\n            value += amount;\n        }} else {{\n            value -= amount;\n        }}\n    }}\n"
            )
        })
        .collect::<String>();
    let body = format!(
        "function ordinary_work() {{\n    let value = 0;\n{statements}    return value;\n}}\n"
    );
    let mut files = vec![
        (
            "provider.js".to_owned(),
            format!("export function f() {{}}\n{body}"),
        ),
        (
            "facade.js".to_owned(),
            format!("export {{ f }} from './provider.js';\n{body}"),
        ),
        (
            "bridge.js".to_owned(),
            format!("export * from './facade.js';\n{body}"),
        ),
    ];
    for index in 0..497 {
        files.push((format!("consumer_{index:03}.js"), format!("import './provider.js';\nexport {{ f as alias }} from './facade.js';\nexport * from './bridge.js';\n{body}")));
    }
    assert_eq!(files.len(), 500);
    assert!(
        files
            .iter()
            .all(|(_, text)| (100..=200).contains(&text.lines().count()))
    );
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let input = snapshot(&borrowed);
    assert_eq!(input.documents.len(), 500);
    let selected = references::project(&input, &["consumer_000.js".into()], 20, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(selected["counts"]["scannedDocuments"], 1);
    assert_eq!(selected["counts"]["mappedSites"], 3);
    assert_eq!(selected["counts"]["unresolvedSites"], 0);
    assert_eq!(selected["production"].as_array().unwrap().len(), 2);
    assert_eq!(
        edge(&selected, "production", "consumer_000.js", "provider.js")["count"],
        2
    );
    assert_eq!(
        edge(&selected, "production", "consumer_000.js", "facade.js")["count"],
        1
    );
    assert!(!has_edge(&selected, "consumer_000.js", "bridge.js"));
    assert_eq!(
        module_paths(&selected),
        ["bridge.js", "consumer_000.js", "facade.js", "provider.js"]
    );
    assert_javascript_native_modules(&input, &selected);
    let complete = scaled_checkout_projection(&input, 20);
    assert_eq!(complete["counts"]["scannedDocuments"], 500);
    assert_eq!(complete["counts"]["mappedSites"], 1493);
    assert_eq!(complete["counts"]["unresolvedSites"], 0);
    assert_eq!(complete["production"].as_array().unwrap().len(), 996);
    assert_eq!(module_paths(&complete).len(), 500);
    for index in 0..497 {
        let source = format!("consumer_{index:03}.js");
        assert_eq!(
            edge(&complete, "production", &source, "provider.js")["count"],
            2
        );
        assert_eq!(
            edge(&complete, "production", &source, "facade.js")["count"],
            1
        );
        assert!(!has_edge(&complete, &source, "bridge.js"));
    }
    assert_eq!(
        edge(&complete, "production", "facade.js", "provider.js")["count"],
        1
    );
    assert_eq!(
        edge(&complete, "production", "bridge.js", "provider.js")["count"],
        1
    );
    for data in [&selected, &complete] {
        assert!(data["tests"].as_array().unwrap().is_empty());
        assert!(data["externalPackages"].as_array().unwrap().is_empty());
    }
}

#[test]
fn references_javascript_module_and_exports_spellings_are_lexical_not_commonjs_hazards() {
    for name in ["module", "exports"] {
        for facade in [
            format!(
                "import {{ original as {name} }} from './origin.js'; export {{ {name} as visible }};"
            ),
            format!("export {{ original as {name} }} from './origin.js';"),
        ] {
            let input = snapshot(&[
                ("use.js", "export * from './facade.js';"),
                ("facade.js", &facade),
                ("origin.js", "export function original() {}"),
            ]);
            let data = project_javascript_source(&input, 20);
            assert_eq!(
                edge(&data, "production", "use.js", "origin.js")["count"],
                1,
                "{facade}: {data}"
            );
            assert!(!has_edge(&data, "use.js", "facade.js"));
            assert_eq!(data["counts"]["mappedSites"], 1);
            assert_eq!(data["counts"]["unresolvedSites"], 0);
            assert_javascript_native_modules(&input, &data);
        }
        let provider = format!("const {name} = 1; export {{ {name} as visible }};");
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", &provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            edge(&data, "production", "use.js", "provider.js")["count"],
            1,
            "{provider}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], 1);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
}

#[test]
fn references_javascript_unstable_writes_invalidate_only_the_owned_alias() {
    let mut cases = Vec::new();
    for operator in ["of", "in"] {
        for (target, resolves) in [("alias", false), ("let alias", true)] {
            cases.push((
                format!("for ({target} {operator} replacements) {{}}"),
                resolves,
            ));
        }
    }
    cases.extend([
        ("const text = `${alias = replacement}`;".into(), false),
        ("const text = `alias = replacement`;".into(), true),
    ]);
    for (write, resolves) in cases {
        let provider =
            format!("function original() {{}} let alias = original; {write} export {{ alias }};");
        let input = snapshot(&[
            ("use.js", "export * from './provider.js';"),
            ("provider.js", &provider),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(
            has_edge(&data, "use.js", "provider.js"),
            resolves,
            "{provider}: {data}"
        );
        assert_eq!(data["counts"]["mappedSites"], usize::from(resolves));
        assert_eq!(data["counts"]["unresolvedSites"], usize::from(!resolves));
        assert_eq!(
            data["production"].as_array().unwrap().len(),
            usize::from(resolves)
        );
        assert_eq!(
            data["unresolved"].as_array().unwrap().len(),
            usize::from(!resolves)
        );
    }
}

#[test]
fn references_javascript_review_local_alias_bindings_do_not_collapse_star_identity() {
    for declaration in ["const", "let", "var"] {
        for source in [
            "export * from './a.js'; export * from './b.js';",
            "export * from './b.js'; export * from './a.js';",
        ] {
            let facade = format!("import {{ f as g }} from './a.js'; export {declaration} f = g;");
            let input = snapshot(&[
                ("use.js", source),
                ("a.js", "export function f() {}"),
                ("b.js", &facade),
            ]);
            let a = input
                .documents
                .iter()
                .find(|doc| doc.key.path == "a.js")
                .unwrap()
                .declarations
                .iter()
                .find(|row| row.name.as_deref() == Some("f"))
                .unwrap();
            let b = input
                .documents
                .iter()
                .find(|doc| doc.key.path == "b.js")
                .unwrap()
                .declarations
                .iter()
                .find(|row| row.kind == "variable" && row.name.as_deref() == Some("f"))
                .unwrap();
            assert_ne!(a.syntax_id, b.syntax_id);
            let data = project_javascript_source(&input, 20);
            assert!(
                data["production"].as_array().unwrap().is_empty(),
                "{declaration}: {source}: {data}"
            );
            assert_eq!(data["counts"]["mappedSites"], 0);
            assert_eq!(data["counts"]["unresolvedSites"], 2);
        }
    }
    for declaration in ["const", "let", "var"] {
        let facade = format!("import {{ f as g }} from './a.js'; export {declaration} f = g;");
        let mut input = snapshot(&[
            ("use.js", "export * from './b.js';"),
            ("a.js", "export function f() {}"),
            ("b.js", &facade),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.js", "b.js")["count"], 1);
        assert!(!has_edge(&data, "use.js", "a.js"));
        assert_eq!(data["counts"]["unresolvedSites"], 0);
        input
            .documents
            .iter_mut()
            .find(|doc| doc.key.path == "b.js")
            .unwrap()
            .declarations
            .retain(|row| !(row.kind == "variable" && row.name.as_deref() == Some("f")));
        let missing = project_javascript_source(&input, 20);
        assert!(
            missing["production"].as_array().unwrap().is_empty(),
            "{declaration}: {missing}"
        );
        assert_eq!(missing["counts"]["unresolvedSites"], 1);
    }
    for source in [
        "export * from './a.js'; export * from './b.js';",
        "export * from './b.js'; export * from './a.js';",
    ] {
        let input = snapshot(&[
            ("use.js", source),
            ("a.js", "export function f() {}"),
            (
                "b.js",
                "import { f as g } from './a.js'; export { g as f };",
            ),
        ]);
        let data = project_javascript_source(&input, 20);
        assert_eq!(edge(&data, "production", "use.js", "a.js")["count"], 2);
        assert!(!has_edge(&data, "use.js", "b.js"));
        assert_eq!(data["counts"]["mappedSites"], 2);
        assert_eq!(data["counts"]["unresolvedSites"], 0);
    }
}

#[test]
fn references_javascript_review_trailing_slash_never_selects_sibling_file() {
    let input = snapshot(&[
        ("use.js", "export * from './lib/';"),
        ("lib.js", "export function decoy() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert!(!has_edge(&data, "use.js", "lib.js"), "{data}");
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);

    let input = snapshot(&[
        ("use.js", "export * from './lib/';"),
        ("lib.js", "export function decoy() {}"),
        ("lib/index.js", "export function actual() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert!(!has_edge(&data, "use.js", "lib.js"), "{data}");
    assert_eq!(
        edge(&data, "production", "use.js", "lib/index.js")["count"],
        1
    );
    assert_eq!(data["counts"]["mappedSites"], 1);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
}

#[test]
fn references_javascript_review_stars_into_commonjs_files_remain_unknown() {
    let input = snapshot(&[
        ("use.js", "export * from './provider.cjs';"),
        ("provider.cjs", "export function value() {}"),
    ]);
    let data = project_javascript_source(&input, 20);
    assert!(data["production"].as_array().unwrap().is_empty(), "{data}");
    assert_eq!(data["counts"]["mappedSites"], 0);
    assert_eq!(data["counts"]["unresolvedSites"], 1);
}

#[test]
fn references_javascript_star_export_fanout_exhausts_scaled_work_atomically() {
    let provider = (0..256)
        .map(|index| format!("export function value_{index:03}() {{}}\n"))
        .collect::<String>();
    let consumer = "export * from './provider.js';\n".repeat(512);
    let input = snapshot(&[("provider.js", &provider), ("consumer.js", &consumer)]);
    assert_eq!(input.documents.len(), 2);
    assert!(provider.len() + consumer.len() < 32 * 1024);

    // Repeated star clauses merge 256 real exported names 512 times. This
    // exhausts the normally sized work allowance, not a byte/AST/site cap.
    // An Err from the public projection API contains no partial projection.
    let error = references::project(&input, &[], 1, &mut || Ok(())).unwrap_err();
    assert_eq!(error.to_string(), "bounded_work: reference owner lookup");
}

#[test]
fn references_javascript_review_500_consumers_share_a_200_name_barrel_within_budget() {
    let statements = (0..110)
        .map(|index| format!("    value += {index};\n"))
        .collect::<String>();
    let body = format!(
        "function ordinary_work() {{\n    let value = 0;\n{statements}    return value;\n}}\n"
    );
    let mut files = Vec::new();
    let mut barrel = String::new();
    for provider in 0..20 {
        let exports = (0..10)
            .map(|name| format!("export function value_{provider:02}_{name:02}() {{}}\n"))
            .collect::<String>();
        files.push((
            format!("provider_{provider:02}.js"),
            format!("{exports}{body}"),
        ));
        barrel.push_str(&format!("export * from './provider_{provider:02}.js';\n"));
    }
    files.push(("barrel.js".to_owned(), format!("{barrel}{body}")));
    for consumer in 0..500 {
        files.push((
            format!("consumer_{consumer:03}.js"),
            format!("export * from './barrel.js';\n{body}"),
        ));
    }
    assert_eq!(files.len(), 521);
    assert!(
        files
            .iter()
            .all(|(_, text)| (100..=200).contains(&text.lines().count()))
    );
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let input = snapshot(&borrowed);
    assert_eq!(input.documents.len(), 521);
    let data = references::project(&input, &["**".into()], 1, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(data["counts"]["scannedDocuments"], 521);
    assert_eq!(data["counts"]["mappedSites"], 520);
    assert_eq!(data["counts"]["unresolvedSites"], 0);
    assert_eq!(data["production"].as_array().unwrap().len(), 10020);
    assert_eq!(module_paths(&data).len(), 521);
    for provider in 0..20 {
        let target = format!("provider_{provider:02}.js");
        assert_eq!(edge(&data, "production", "barrel.js", &target)["count"], 1);
        for consumer in 0..500 {
            let source = format!("consumer_{consumer:03}.js");
            let pair = edge(&data, "production", &source, &target);
            assert_eq!(pair["count"], 1);
            assert_eq!(pair["omittedSites"], 0);
            assert_eq!(pair["sites"].as_array().unwrap().len(), 1);
        }
    }
    for consumer in 0..500 {
        assert!(!has_edge(
            &data,
            &format!("consumer_{consumer:03}.js"),
            "barrel.js"
        ));
    }
    assert!(data["tests"].as_array().unwrap().is_empty());
    assert!(data["externalPackages"].as_array().unwrap().is_empty());
}

/// One compile-shaped file of each kind that nests past the walk bounds.
fn over_deep_sources(depth: usize) -> Vec<(&'static str, String)> {
    let nest = |open: &str, close: &str, inner: &str| {
        format!("{}{inner}{}", open.repeat(depth), close.repeat(depth))
    };
    vec![
        (
            "deep.rs",
            format!("pub fn deep() {{ custom!({}); }}\n", nest("(", ")", "")),
        ),
        (
            "deep.rs",
            format!("pub fn deep() -> i32 {{ {} }}\n", nest("(", ")", "1")),
        ),
        (
            "deep.rs",
            format!(
                "pub fn deep() {{ {} }}\n",
                nest("{", "}", "crate::ok::run();")
            ),
        ),
        (
            "deep.rs",
            format!("{}\n", nest("mod a {", "}", "pub fn run() {}")),
        ),
        ("deep.rs", format!("use a::{};\n", nest("{b::", "}", "c"))),
        (
            "deep.js",
            format!("function deep() {{ return {}; }}\n", nest("[", "]", "")),
        ),
        (
            "deep.js",
            format!("function deep() {{ let {} = 1; }}\n", nest("[", "]", "x")),
        ),
        (
            "deep.js",
            format!("function deep() {{ return a{}; }}\n", ".b".repeat(depth)),
        ),
        (
            "Deep.java",
            format!(
                "class Deep {{ int d() {{ return {}; }} }}\n",
                nest("(", ")", "1")
            ),
        ),
        ("Deep.java", format!("{}\n", nest("class A {", "}", ""))),
        (
            "deep.py",
            format!("def deep():\n    return {}\n", nest("(", ")", "1")),
        ),
    ]
}

#[test]
fn an_over_deep_file_is_partial_and_the_rest_of_the_checkout_is_served() {
    for (path, source) in over_deep_sources(400) {
        let input = snapshot(&[
            ("src/lib.rs", "pub mod ok; pub mod other;"),
            ("src/ok.rs", "pub fn run() { crate::other::run(); }"),
            ("src/other.rs", "pub fn run() {}"),
            (path, source.as_str()),
        ]);
        let projection = references::project(&input, &[], 5, &mut || Ok(())).unwrap();
        let data = &projection.data;
        let partial = data["partialFiles"].as_array().unwrap();
        assert_eq!(partial.len(), 1, "{path}: {source:.60}: {partial:?}");
        assert_eq!(partial[0]["path"], path);
        assert_eq!(partial[0]["reason"], "depth_limit");
        assert!(partial[0]["subtrees"].as_u64().unwrap() >= 1);
        let range = partial[0]["range"]["start"].as_u64().unwrap() as usize
            ..partial[0]["range"]["end"].as_u64().unwrap() as usize;
        assert!(range.start > 0 && range.end <= source.len());
        assert!(
            data["limitations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|limit| limit.as_str().unwrap().contains("partialFiles"))
        );
        assert!(
            data["production"].as_array().unwrap().iter().any(|edge| {
                edge["source"]["path"] == "src/ok.rs" && edge["target"]["path"] == "src/other.rs"
            }),
            "{path}: {data}"
        );
    }
}

#[test]
fn a_path_filter_still_reports_a_partial_file_that_feeds_resolution() {
    let (path, source) = over_deep_sources(400).remove(5);
    let input = snapshot(&[("ok.js", "export const ok = 1;"), (path, source.as_str())]);
    let projection = references::project(&input, &["ok.js".to_owned()], 5, &mut || Ok(())).unwrap();
    assert_eq!(projection.data["partialFiles"][0]["path"], path);
}

#[test]
fn nesting_at_any_depth_around_the_bound_indexes_and_projects() {
    // An enclosing node records its name, callee and invocation before walking its children,
    // so a child skipped at the bound can span one: the gap must not claim that candidate.
    let shapes: [(&str, &str, &str, &str, &str); 7] = [
        ("deep.rs", "fn f() { ", "g(", "1", ")"),
        ("deep.rs", "fn f() { ", "a::g(", "1", ")"),
        ("deep.rs", "fn f() { ", "x.g(", "1", ")"),
        ("deep.rs", "", "fn g() {", "", "}"),
        ("deep.js", "function f() { ", "a.g(", "1", ")"),
        (
            "Deep.java",
            "class Deep { int d() { return ",
            "a.g(",
            "1",
            ")",
        ),
        ("deep.py", "x = ", "a.g(", "1", ")"),
    ];
    for (path, prefix, open, inner, close) in shapes {
        for depth in 30..140 {
            let tail = match (prefix, path) {
                ("", _) => "",
                (_, "deep.rs") => "; }",
                (_, "deep.js") => "; }",
                (_, "Deep.java") => "; } }",
                _ => "",
            };
            let source = format!(
                "{prefix}{}{inner}{}{tail}\n",
                open.repeat(depth),
                close.repeat(depth)
            );
            let input = snapshot(&[(path, source.as_str())]);
            references::project(&input, &[], 5, &mut || Ok(()))
                .unwrap_or_else(|error| panic!("{path} {open} at {depth}: {error:#}"));
        }
    }
}

#[test]
fn extremely_deep_sources_stay_bounded_and_never_overflow_the_stack() {
    for (path, source) in over_deep_sources(50_000) {
        let input = snapshot(&[("ok.rs", "pub fn run() {}"), (path, source.as_str())]);
        let projection = references::project(&input, &[], 5, &mut || Ok(())).unwrap();
        assert_eq!(projection.data["partialFiles"][0]["path"], path);
    }
}

#[test]
fn a_file_past_the_visit_bound_is_partial_too() {
    let source = format!("const v = [{}];\n", "0,".repeat(1_000_001));
    let input = snapshot(&[
        ("ok.js", "export const ok = 1;"),
        ("wide.js", source.as_str()),
    ]);
    let projection = references::project(&input, &[], 5, &mut || Ok(())).unwrap();
    assert_eq!(projection.data["partialFiles"][0]["path"], "wide.js");
    assert_eq!(projection.data["partialFiles"][0]["reason"], "visit_limit");
}

#[test]
fn a_hazard_past_the_walk_bounds_keeps_the_export_proof_unknown() {
    let resolve = |deep: usize| {
        let barrel = format!(
            "export * from './p.js';\nconst d = {}module{};\n",
            "[".repeat(deep),
            "]".repeat(deep)
        );
        let input = snapshot(&[
            ("barrel.js", barrel.as_str()),
            ("p.js", "export const name = 1;\n"),
            ("use.js", "import { name } from './barrel.js';\nname;\n"),
        ]);
        let data = references::project(&input, &[], 5, &mut || Ok(()))
            .unwrap()
            .data;
        (
            data["production"].clone(),
            data["unresolved"].as_array().unwrap().len(),
        )
    };
    let (shallow, shallow_unresolved) = resolve(2);
    let (deep, deep_unresolved) = resolve(200);
    assert!(shallow_unresolved >= 1);
    assert_eq!(deep_unresolved, shallow_unresolved);
    assert_eq!(
        deep.as_array().unwrap().len(),
        shallow.as_array().unwrap().len()
    );

    let resolve = |deep: usize| {
        let module = format!(
            "from p import *\n{}exec(code){}\n",
            "[".repeat(deep),
            "]".repeat(deep)
        );
        let input = snapshot(&[
            ("a.py", module.as_str()),
            ("p.py", "name = 1\n"),
            ("use.py", "from a import name\n"),
        ]);
        let data = references::project(&input, &[], 5, &mut || Ok(()))
            .unwrap()
            .data;
        data["unresolved"].as_array().unwrap().len()
    };
    assert_eq!(resolve(200), resolve(2));
}

#[test]
fn a_rust_use_list_past_the_walk_bounds_names_its_file() {
    let deep = format!("use a::{}c{};\n", "{b::".repeat(100), "}".repeat(100));
    let input = snapshot(&[("deep.rs", deep.as_str())]);
    let data = references::project(&input, &[], 5, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(data["partialFiles"][0]["path"], "deep.rs");
}

/// One file of each language with each kind of parser error.
fn broken_sources() -> Vec<(&'static str, &'static str)> {
    vec![
        ("broken.rs", "pub fn broken( {\n"),
        ("broken.rs", "pub fn broken() { let x = ; }\n"),
        ("broken.rs", "pub fn broken() {\n"),
        ("broken.rs", "use crate::{ok;\n"),
        ("broken.rs", "}}}\n"),
        ("broken.js", "export function broken( {\n"),
        ("broken.js", "function broken() { return ; ) }\n"),
        ("broken.js", "const s = `open;\n"),
        ("broken.js", "import { from './ok.js';\n"),
        ("Broken.java", "public class Broken extends {\n"),
        ("Broken.java", "class Broken { void f( { } }\n"),
        ("Broken.java", "package ;\nclass Broken {}\n"),
        ("broken.py", "def broken(:\n    pass\n"),
        ("broken.py", "class Broken\n    pass\n"),
        ("broken.py", "x = (\n"),
        ("broken.py", "from . import (\n"),
        ("broken.py", "for in y:\n  pass\n"),
        ("broken.py", "try:\n  pass\nexcept E as:\n  pass\n"),
        ("broken.py", "match z:\n  case A() as :\n    pass\n"),
        ("broken.py", "with a as:\n  pass\n"),
        ("broken.py", "import a as\n"),
        ("broken.py", "from a import b as\n"),
        ("broken.py", "x = \ny = x\nz = \n"),
    ]
}

#[test]
fn a_file_with_a_syntax_error_is_partial_and_the_rest_of_the_checkout_is_served() {
    for (path, source) in broken_sources() {
        let input = snapshot(&[
            ("src/lib.rs", "pub mod ok; pub mod other;"),
            ("src/ok.rs", "pub fn run() { crate::other::run(); }"),
            ("src/other.rs", "pub fn run() {}"),
            ("a.py", "import b\n"),
            ("b.py", "VALUE = 1\n"),
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const value = 1;\n"),
            (path, source),
        ]);
        let projection = references::project(&input, &[], 5, &mut || Ok(()))
            .unwrap_or_else(|error| panic!("{path}: {source}: {error:#}"));
        let data = &projection.data;
        let partial = data["partialFiles"].as_array().unwrap();
        assert_eq!(partial.len(), 1, "{path}: {source}: {partial:?}");
        assert_eq!(partial[0]["path"], path);
        assert_eq!(partial[0]["reason"], "syntax_error");
        assert!(partial[0]["subtrees"].as_u64().unwrap() >= 1);
        assert!(
            data["limitations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|limit| limit.as_str().unwrap().contains("syntax errors")),
        );
        for (from, to) in [
            ("src/ok.rs", "src/other.rs"),
            ("a.py", "b.py"),
            ("a.js", "b.js"),
        ] {
            assert!(
                data["production"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|edge| edge["source"]["path"] == from && edge["target"]["path"] == to),
                "{path}: {source}: {from} -> {to}: {data}"
            );
        }
    }
}

#[test]
fn a_clean_checkout_has_no_partial_files_and_no_partial_limitation() {
    let input = snapshot(&[("ok.js", "export const ok = 1;")]);
    let data = references::project(&input, &[], 5, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(data["partialFiles"], serde_json::json!([]));
    assert!(!data["limitations"].to_string().contains("partialFiles"));
}

#[test]
fn a_path_filter_still_reports_a_broken_file_that_feeds_resolution() {
    let input = snapshot(&[("ok.js", "export const ok = 1;"), ("broken.js", "(")]);
    let projection = references::project(&input, &["ok.js".to_owned()], 5, &mut || Ok(())).unwrap();
    assert_eq!(projection.data["partialFiles"][0]["path"], "broken.js");
}

/// #837 (Prime2 review of #861): a `prefix` scopes `partialFiles` and their limitation to
/// files under it, on the scoped projection and on the resolved base alike; a prefix with no
/// source under it reports none. Without a prefix the list stays checkout-wide.
#[test]
fn a_prefix_scopes_partial_files_to_its_directory() {
    let input = snapshot(&[
        ("web/a.js", "import './c.js';\n"),
        ("web/c.js", "export const c = 1;\n"),
        ("admin/b.js", "("),
    ]);
    let base = references::resolve_all(&input, &mut || Ok(())).unwrap();
    for (prefix, scanned) in [("web", 2), ("nowhere", 0)] {
        let scoped = references::project_under(&input, &[], Some(prefix), 5, &mut || Ok(()))
            .unwrap()
            .data;
        let selected = base
            .select_under(&[], Some(prefix), 5, &mut || Ok(()))
            .unwrap()
            .data;
        for data in [&scoped, &selected] {
            assert_eq!(
                data["partialFiles"],
                serde_json::json!([]),
                "{prefix}: {data}"
            );
            assert!(
                !data["limitations"].to_string().contains("syntax errors"),
                "{prefix}: {data}"
            );
            assert_eq!(data["counts"]["scannedDocuments"], scanned, "{prefix}");
        }
        assert_eq!(scoped, selected, "{prefix}");
    }
    let admin = references::project_under(&input, &[], Some("admin"), 5, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(admin["partialFiles"][0]["path"], "admin/b.js");
    let whole = references::project(&input, &[], 5, &mut || Ok(()))
        .unwrap()
        .data;
    assert_eq!(whole["partialFiles"][0]["path"], "admin/b.js");
}

#[test]
fn a_whole_file_of_garbage_is_partial() {
    for (path, source) in [
        ("g.rs", "\u{1}\u{2} }}} é ((( \u{1F600}"),
        ("g.js", "\u{1}\u{2} }}} é ((( \u{1F600}"),
        ("G.java", "\u{1}\u{2} }}} é ((( \u{1F600}"),
        ("g.py", "\u{1}\u{2} }}} é ((( \u{1F600}"),
    ] {
        let input = snapshot(&[("ok.js", "export const ok = 1;"), (path, source)]);
        let projection = references::project(&input, &[], 5, &mut || Ok(())).unwrap();
        assert_eq!(projection.data["partialFiles"][0]["path"], path);
    }
}

/// `outcome` with a shallow control and a broken spelling of the same checkout: the broken
/// one may only lose edges, never gain or move one.
fn only_loses_edges(control: &[(&str, &str)], broken: &[(&str, &str)]) -> Vec<(String, String)> {
    let (control, _) = outcome(control);
    let (broken, _) = outcome(broken);
    for edge in &broken {
        assert!(control.contains(edge), "{edge:?} not in {control:?}");
    }
    broken
}

/// True when the production edges hold `from -> to`.
fn has(edges: &[(String, String)], from: &str, to: &str) -> bool {
    edges.iter().any(|(a, b)| a == from && b == to)
}

#[test]
fn a_rust_import_lost_to_a_syntax_error_never_lets_a_competing_binding_win() {
    // The lost alias competes with the wildcard, and with a surviving explicit import.
    let files = |consumer: &'static str| {
        [
            ("src/lib.rs", "mod p; mod q; mod consumer;\n"),
            ("src/p.rs", "pub mod foo { pub fn f() {} }\n"),
            ("src/q.rs", "pub fn f() {}\n"),
            ("src/consumer.rs", consumer),
        ]
    };
    let wrong = ("src/consumer.rs", "src/p.rs");
    let control = files("use crate::p::*; use crate::q as foo; fn run() { foo::f(); }\n");
    assert!(!has(&outcome(&control).0, wrong.0, wrong.1));
    assert!(has(&outcome(&control).0, wrong.0, "src/q.rs"));
    for broken in [
        "use crate::p::*; use crate::q as foo fn run() { foo::f(); }\n",
        "use crate::p::*; use crate::{q as foo; fn run() { foo::f(); }\n",
        "use crate::p::*; use crate::q as; fn run() { foo::f(); }\n",
        "use crate::p::*; fn run() { use crate::q as foo; foo::f( }\n",
    ] {
        let edges = outcome(&files(broken)).0;
        assert!(
            !has(&edges, "src/consumer.rs", "src/p.rs"),
            "{broken}: {edges:?}"
        );
    }
}

#[test]
fn a_rust_module_with_a_syntax_error_proves_no_name_absent_for_its_importers() {
    let files = |q: &'static str| {
        [
            ("src/lib.rs", "pub mod p; pub mod q; pub mod consumer;\n"),
            ("src/p.rs", "pub fn f() {}\n"),
            ("src/q.rs", q),
            (
                "src/consumer.rs",
                "use crate::p::*; use crate::q::*; fn run() { f(); }\n",
            ),
        ]
    };
    // Both globs bind `f`, so it is ambiguous. Losing q's `f` must not leave p's alone.
    let control = files("pub fn f() {}\n");
    let broken = files("pub fn f() { (\n");
    only_loses_edges(&control, &broken);
    let target = |q: &'static str| {
        let data = references::project(&snapshot(&files(q)), &[], 5, &mut || Ok(()))
            .unwrap()
            .data;
        data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|site| site["source"]["path"] == "src/consumer.rs")
            .count()
    };
    assert_eq!(target("pub fn f() { (\n"), target("pub fn f() {}\n"));
}

#[test]
fn a_module_a_broken_file_may_own_has_no_proved_crate() {
    let files = |main: &'static str| {
        [
            ("src/lib.rs", "mod x; mod y;\n"),
            ("src/x.rs", "fn run() { crate::y::f(); }\n"),
            ("src/y.rs", "pub fn f() {}\n"),
            ("src/main.rs", main),
        ]
    };
    let control = "mod x; mod y { pub fn f() {} } fn main() {}\n";
    assert!(!has(&outcome(&files(control)).0, "src/x.rs", "src/y.rs"));
    for broken in [
        "(mod x; mod y { pub fn f() {} } fn main() {}\n",
        "mod (x; mod y { pub fn f() {} } fn main() {}\n",
        "mod ; mod y { pub fn f() {} } fn main() {}\n",
    ] {
        let edges = outcome(&files(broken)).0;
        assert!(!has(&edges, "src/x.rs", "src/y.rs"), "{broken}: {edges:?}");
    }
    // Everything below a possibly owned module has the same unknown owner.
    let edges = outcome(&[
        ("src/lib.rs", "mod x; mod y;\n"),
        ("src/x.rs", "mod z;\n"),
        ("src/x/z.rs", "fn run() { crate::y::f(); }\n"),
        ("src/y.rs", "pub fn f() {}\n"),
        ("src/main.rs", "(mod x; fn main() {}\n"),
    ])
    .0;
    assert!(!has(&edges, "src/x/z.rs", "src/y.rs"), "{edges:?}");
}

#[test]
fn a_module_already_ambiguous_still_passes_a_lost_owner_to_what_lies_below_it() {
    // `src/mod.rs` makes x ambiguous before the broken main.rs is considered.
    let files = |main: &'static str| {
        [
            ("src/lib.rs", "mod x; pub fn f() {}\n"),
            ("src/mod.rs", "mod x;\n"),
            ("src/x.rs", "mod z;\n"),
            ("src/x/z.rs", "fn run() { crate::f(); }\n"),
            ("src/main.rs", main),
        ]
    };
    assert!(
        outcome(&files("mod x; pub fn f() {} fn main() {}\n"))
            .0
            .is_empty()
    );
    let edges = outcome(&files("(mod x; pub fn f() {} fn main() {}\n")).0;
    assert!(!has(&edges, "src/x/z.rs", "src/lib.rs"), "{edges:?}");
}

#[test]
fn a_broken_binary_that_declares_no_module_leaves_the_library_proved() {
    let edges = outcome(&[
        ("src/lib.rs", "mod x; mod y;\n"),
        ("src/x.rs", "fn run() { crate::y::f(); }\n"),
        ("src/y.rs", "pub fn f() {}\n"),
        ("src/main.rs", "fn main() { (\n"),
    ])
    .0;
    assert!(has(&edges, "src/x.rs", "src/y.rs"), "{edges:?}");
}

#[test]
fn a_java_package_of_unknown_place_never_falls_back_to_the_standard_library() {
    let files = |hidden: &'static str, user: &'static str| {
        [("Hidden.java", hidden), ("app/Use.java", user)]
    };
    for user in [
        "package app; import javax.swing.Local; class Use {}\n",
        "package app; import javax.swing.*; class Use {}\n",
    ] {
        let control = files("package javax.swing; public class Local {}\n", user);
        assert!(
            outcome(&control).1 == 0 || has(&outcome(&control).0, "app/Use.java", "Hidden.java")
        );
        for broken in [
            "package ; public class Local {}\n",
            "@Foo( pakage javax.swing;\npublic class Local {}\n",
            "import pakage javax.swing;\npublic class Local {}\n",
        ] {
            let (edges, unresolved) = outcome(&files(broken, user));
            assert!(unresolved >= 1, "{broken}: {user}: {edges:?}");
            assert!(
                edges.iter().all(|(from, _)| from != "app/Use.java"),
                "{edges:?}"
            );
        }
    }
}

#[test]
fn a_rust_path_into_a_broken_module_stays_unknown() {
    let files = |q: &'static str| {
        [
            ("src/lib.rs", "pub mod q; pub mod consumer;\n"),
            ("src/q.rs", q),
            ("src/consumer.rs", "fn run() { crate::q::inner::f(); }\n"),
            ("src/q/inner.rs", "pub fn f() {}\n"),
        ]
    };
    let control = files("pub mod inner;\n");
    assert!(has(
        &outcome(&control).0,
        "src/consumer.rs",
        "src/q/inner.rs"
    ));
    let broken = files("pub mod inner\nfn (\n");
    let edges = outcome(&broken).0;
    assert!(
        !has(&edges, "src/consumer.rs", "src/q/inner.rs"),
        "{edges:?}"
    );
}

#[test]
fn a_java_explicit_import_in_a_broken_file_stays_unknown() {
    // A second import of `Target` makes the first ambiguous; syntax can hide that one.
    let files = |consumer: &'static str| {
        [
            ("a/Target.java", "package a; public class Target {}\n"),
            ("b/Target.java", "package b; public class Target {}\n"),
            ("c/Consumer.java", consumer),
        ]
    };
    let control = files("package c; import a.Target; import b.Target; class Consumer {}\n");
    let broken = files("package c; import a.Target; import b.Target class Consumer { (\n");
    only_loses_edges(&control, &broken);
    let broken = files("package c; import a.Target; imprt b.Target; class Consumer {}\n");
    assert!(outcome(&broken).0.is_empty(), "{:?}", outcome(&broken).0);
}

#[test]
fn a_java_type_lost_to_a_syntax_error_never_leaves_its_duplicate_unique() {
    let files = |second: &'static str| {
        [
            ("p/One.java", "package p; public class Target {}\n"),
            ("p/Two.java", second),
            ("c/Use.java", "package c; import p.Target; class Use {}\n"),
        ]
    };
    let control = files("package p; public class Target {}\n");
    let broken = files("package p; public clas Target {}\n");
    assert!(!has(&outcome(&control).0, "c/Use.java", "p/One.java"));
    let edges = only_loses_edges(&control, &broken);
    assert!(!has(&edges, "c/Use.java", "p/One.java"), "{edges:?}");
}

#[test]
fn a_java_shadow_lost_to_a_syntax_error_never_proves_a_package_path() {
    // In package c, a top-level type `pkg` shadows the package `pkg`.
    let files = |shadow: &'static str| {
        [
            ("pkg/Target.java", "package pkg; public class Target {}\n"),
            ("c/Shadow.java", shadow),
            (
                "c/Use.java",
                "package c; class Use { pkg.Target target; }\n",
            ),
        ]
    };
    let control = files("package c; class pkg { static class Target {} }\n");
    let broken = files("package c; clas pkg { static class Target {} }\n");
    assert!(!has(&outcome(&control).0, "c/Use.java", "pkg/Target.java"));
    let edges = only_loses_edges(&control, &broken);
    assert!(!has(&edges, "c/Use.java", "pkg/Target.java"), "{edges:?}");
}

#[test]
fn a_java_on_demand_import_of_a_broken_package_proves_nothing() {
    let files = |second: &'static str| {
        [
            ("p/One.java", "package p; public class One {}\n"),
            ("p/Two.java", second),
            ("c/Use.java", "package c; import p.*; class Use {}\n"),
        ]
    };
    let control = files("package p; public class One {}\n");
    let broken = files("package p; public clas One {}\n");
    assert!(!has(&outcome(&control).0, "c/Use.java", "p/One.java"));
    let edges = only_loses_edges(&control, &broken);
    assert!(!has(&edges, "c/Use.java", "p/One.java"), "{edges:?}");
}

#[test]
fn a_java_package_declaration_lost_to_a_syntax_error_could_be_any_package() {
    let files = |second: &'static str| {
        [
            ("p/One.java", "package p; public class Target {}\n"),
            ("q/Two.java", second),
            ("c/Use.java", "package c; import p.Target; class Use {}\n"),
        ]
    };
    let control = files("package p; public class Target {}\n");
    assert!(!has(&outcome(&control).0, "c/Use.java", "p/One.java"));
    for broken in [
        "package p public class Target { (\n",
        "package ; public class Target {}\n",
        "package p.; public class Target {}\n",
        "( package p; public class Target {}\n",
    ] {
        let edges = outcome(&files(broken)).0;
        assert!(
            !has(&edges, "c/Use.java", "p/One.java"),
            "{broken}: {edges:?}"
        );
    }
    // The lost declaration can hide inside the file's first item.
    for broken in [
        "@Foo( package p;\npublic class Target {}\n",
        "import package p;\npublic class Target {}\n",
        "class Scratch {\npackage p;\npublic class Target {}\n",
        "class Scratch { void f() {\npackage p;\npublic class Target {}\n",
        "class A {}\n@Foo( package p;\npublic class Target {}\n",
        "@Foo( pakage p;\npublic class Target {}\n",
        "import pakage p;\npublic class Target {}\n",
    ] {
        let edges = outcome(&files(broken)).0;
        assert!(
            !has(&edges, "c/Use.java", "p/One.java"),
            "{broken}: {edges:?}"
        );
    }
    // A broken file that never spells a package is in the unnamed package only.
    let edges = outcome(&[
        ("p/One.java", "public class Other {}\n"),
        ("p/Target.java", "package p; public class Target {}\n"),
        ("Scratch.java", "class Scratch {\n"),
        ("c/Use.java", "package c; import p.Target; class Use {}\n"),
    ])
    .0;
    assert!(has(&edges, "c/Use.java", "p/Target.java"), "{edges:?}");
}

#[test]
fn a_javascript_export_lost_to_a_syntax_error_never_leaves_a_competitor_unique() {
    let files = |q: &'static str| {
        [
            (
                "barrel.js",
                "export * from './p.js';\nexport * from './q.js';\n",
            ),
            ("p.js", "export const name = 1;\n"),
            ("q.js", q),
            ("use.js", "import { name } from './barrel.js';\nname;\n"),
        ]
    };
    let control = files("export const name = 2;\n");
    assert!(!has(&outcome(&control).0, "use.js", "p.js"));
    for broken in ["export const name = (;\n", "expor const name = 2;\n"] {
        let edges = only_loses_edges(&control, &files(broken));
        assert!(!has(&edges, "use.js", "p.js"), "{broken}: {edges:?}");
    }
}

#[test]
fn a_javascript_shadow_lost_to_a_syntax_error_never_proves_a_star_binding() {
    let files = |barrel: &'static str| {
        [
            ("barrel.js", barrel),
            ("p.js", "export const name = 1;\n"),
            ("use.js", "import { name } from './barrel.js';\nname;\n"),
        ]
    };
    let control = files("export * from './p.js';\nexport const name = 2;\n");
    let broken = files("export * from './p.js';\nexport const name = (;\n");
    assert!(!has(&outcome(&control).0, "use.js", "p.js"));
    assert!(
        !has(&outcome(&broken).0, "use.js", "p.js"),
        "{:?}",
        outcome(&broken).0
    );
}

#[test]
fn a_python_binding_lost_to_a_syntax_error_never_leaves_a_competitor_unique() {
    let files = |q: &'static str| {
        [
            ("barrel.py", "from p import *\nfrom q import *\n"),
            ("p.py", "name = 1\n"),
            ("q.py", q),
            ("use.py", "from barrel import name\n"),
        ]
    };
    let control = files("name = 2\n");
    assert!(!has(&outcome(&control).0, "use.py", "p.py"));
    for broken in ["name = (\n", "name = 2 +\n", "def name(:\n    pass\n"] {
        let edges = only_loses_edges(&control, &files(broken));
        assert!(!has(&edges, "use.py", "p.py"), "{broken}: {edges:?}");
    }
}

#[test]
fn a_python_hazard_lost_to_a_syntax_error_keeps_the_export_proof_unknown() {
    // `__all__` in a broken file, and an import outside module scope, which nothing follows.
    let files = |p: &'static str, consumer: &'static str| {
        [("p.py", p), ("q.py", "name = 1\n"), ("use.py", consumer)]
    };
    let edges = outcome(&files(
        "from q import *\n__all__ = ['other'\n",
        "from p import name\n",
    ))
    .0;
    assert!(!has(&edges, "use.py", "q.py"), "{edges:?}");
    let edges = outcome(&files(
        "from q import name\nname = (\n",
        "def f():\n    from p import name\n",
    ))
    .0;
    assert!(!has(&edges, "use.py", "q.py"), "{edges:?}");
}

#[test]
fn a_site_inside_a_parser_error_is_not_a_reference() {
    // `import` here is only recovered text: no surviving statement holds it.
    let (edges, _) = outcome(&[
        ("b.js", "export const value = 1;\n"),
        ("broken.js", "class { import './b.js'; ) (\n"),
    ]);
    assert!(!has(&edges, "broken.js", "b.js"), "{edges:?}");
}

#[test]
fn intact_imports_of_a_broken_file_keep_their_edges() {
    let (edges, _) = outcome(&[
        ("b.js", "export const value = 1;\n"),
        ("broken.js", "import './b.js';\nfunction f( {\n"),
        ("b.py", "VALUE = 1\n"),
        ("broken.py", "import b\ndef f(:\n    pass\n"),
    ]);
    assert!(has(&edges, "broken.js", "b.js"), "{edges:?}");
    assert!(has(&edges, "broken.py", "b.py"), "{edges:?}");
}

/// Rich source of each language, for cutting at any byte and deleting any token.
const FUZZ_SOURCES: [(&str, &str); 4] = [
    (
        "fuzz.rs",
        "//! é\nuse crate::{a::{b, c as d}, e::*};\n#[derive(Debug)]\npub struct S<T> { x: T }\nmod m { pub fn g(x: u32) -> u32 { match x { 0 => 1, _ => vec![x].len() as u32 } } }\nimpl<T: Clone> Tr for S<T> { fn f(&self) -> Option<T> { let c = |y| y + 1; println!(\"{}\", c(1)); Some(self.x.clone()) } }\nmacro_rules! r { () => { 1 } }\n",
    ),
    (
        "Fuzz.java",
        "package a.b;\nimport a.c.D;\nimport static a.c.E.*;\n@Ann(\"é\") public class Fuzz<T> extends Base implements I, J {\n  private int x = 1;\n  public <U> Fuzz(U u) { super(); }\n  void m(String... s) throws X { Runnable r = () -> n(1); for (int i : a) { if (i > 0) r.run(); } }\n  enum E { A, B; }\n  record R(int a) {}\n}\n",
    ),
    (
        "fuzz.py",
        "\"\"\"é\"\"\"\nimport a.b as c\nfrom .d import e, f as g\nfrom h import *\n__all__ = ['x']\nfor p in q:\n    pass\ntry:\n    pass\nexcept E as r:\n    pass\nwith s as t:\n    pass\nmatch u:\n    case A() as v:\n        pass\n@dec(1)\nclass K(Base, metaclass=M):\n    y: int = 1\n    def m(self, *a, k=1, **kw) -> str:\n        if a:\n            return f'{self.y}'\n        return [i for i in a if i]\nasync def x():\n    await y()\n",
    ),
    (
        "fuzz.js",
        "import a, { b as c } from './d.js';\nexport * from './e.js';\nexport const f = (x) => `é${x}`;\nclass G extends H { #p = 1; static s() { return /r/.test('t'); } get q() { return this.#p; } }\nexport default function* i({ j, k: [l] }, ...m) { for (const n of m) { if (n) yield require('./o.js'); } }\n",
    ),
];

fn assert_every_view_succeeds(path: &str, source: &str) {
    let input = snapshot(&[("ok.js", "export const ok = 1;\n"), (path, source)]);
    let label = format!("{path}: {source:?}");
    references::project(&input, &[], 5, &mut || Ok(()))
        .unwrap_or_else(|error| panic!("{label}: {error:#}"));
    let config = trellis::rules::parse(
        "version=1\n[roles.child]\nselect={extends='Base'}\n[[rules]]\nid='r'\nfor_each='child'\nrequire=[{calls='child'}]\n",
    )
    .unwrap();
    let refs = references::project(&input, &[], 5, &mut || Ok(())).unwrap();
    trellis::rules::evaluate(&config, &input, &refs, &[], &mut || Ok(()))
        .unwrap_or_else(|error| panic!("{label}: {error:#}"));
    for doc in &input.documents {
        trellis::metrics::compute(
            &doc.key.language,
            &doc.file.text,
            &doc.declarations,
            &doc.calls,
            &[],
            &mut || Ok(()),
        )
        .unwrap_or_else(|error| panic!("{label}: {error:#}"));
    }
}

/// A file mid-edit can be cut anywhere: every view of it succeeds, whatever the parser recovers.
#[test]
fn a_source_cut_anywhere_or_missing_a_token_never_fails_a_view() {
    const STRIDE: usize = 5;
    for (path, source) in FUZZ_SOURCES {
        let mut cuts: Vec<_> = source.char_indices().map(|(at, _)| at).collect();
        cuts.push(source.len());
        for &at in cuts.iter().step_by(STRIDE) {
            assert_every_view_succeeds(path, &source[..at]);
            let tail = &source[at..];
            let token = tail.chars().next().map_or(0, char::len_utf8);
            assert_every_view_succeeds(path, &format!("{}{}", &source[..at], &tail[token..]));
        }
    }
}

/// Each production edge with its site count, so one lost site can't hide a false one on the
/// same edge.
fn counted(data: &Value) -> std::collections::BTreeMap<(String, String), u64> {
    data["production"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            let path = |end: &str| edge[end]["path"].as_str().unwrap_or("").to_owned();
            (
                (path("source"), path("target")),
                edge["count"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// Checkouts whose sites have competing bindings, one or two per language.
fn competing_checkouts() -> [&'static [(&'static str, &'static str)]; 5] {
    [
        &[
            ("src/lib.rs", "mod p; mod q; mod user;\n"),
            (
                "src/p.rs",
                "pub mod foo { pub fn f() {} }\npub fn g() {}\npub fn h() {}\n",
            ),
            ("src/q.rs", "pub fn f() {}\npub fn g() {}\n"),
            (
                "src/user.rs",
                "use crate::p::*;\nuse crate::q::*;\nuse crate::q as foo;\nfn run() { foo::f(); g(); h(); }\n",
            ),
        ],
        &[
            ("src/lib.rs", "mod x; mod y;\n"),
            ("src/x.rs", "fn run() { crate::y::f(); }\n"),
            ("src/y.rs", "pub fn f() {}\n"),
            (
                "src/main.rs",
                "mod x; mod y { pub fn f() {} } fn main() {}\n",
            ),
        ],
        &[
            ("p/One.java", "package p; public class T {}\n"),
            ("p/Two.java", "package p; public class T {}\n"),
            ("p/Three.java", "package p; public class U {}\n"),
            ("q/Q.java", "package q; public class T {}\n"),
            ("pkg/V.java", "package pkg; public class V {}\n"),
            (
                "c/Use.java",
                "package c;\nimport p.*;\nimport q.T;\nclass Use { T t; p.U u; pkg.V v; }\n",
            ),
            ("c/pkg.java", "package c;\nclass pkg { class V {} }\n"),
        ],
        &[
            ("a.js", "export * from './p.js';\nexport * from './q.js';\n"),
            ("p.js", "export const n = 1;\nexport const m = 2;\n"),
            ("q.js", "export const n = 2;\n"),
            ("use.js", "import { n, m } from './a.js';\nn;\nm;\n"),
        ],
        &[
            ("a.py", "from p import *\nfrom q import *\n"),
            ("p.py", "n = 1\nm = 2\n"),
            ("q.py", "n = 2\n"),
            ("use.py", "from a import n, m\nn\nm\n"),
        ],
    ]
}

/// Checkouts with competing bindings: a broken spelling of any file may lose edges, but a
/// site must never resolve to a target its valid control doesn't have (#563).
#[test]
fn breaking_any_file_at_any_byte_only_loses_edges() {
    const STRIDE: usize = 3;
    let checkouts = competing_checkouts();
    let project = |files: &[(&str, &str)]| {
        references::project(&snapshot(files), &[], 5, &mut || Ok(()))
            .unwrap()
            .data
    };
    let mut failures = Vec::new();
    for files in checkouts {
        let control = counted(&project(files));
        for (index, (path, source)) in files.iter().enumerate() {
            let cuts: Vec<_> = source.char_indices().map(|(at, _)| at).collect();
            for &at in cuts.iter().step_by(STRIDE) {
                for replacement in ["", "("] {
                    let broken = format!("{}{replacement}{}", &source[..at], &source[at + 1..]);
                    let mut changed = files.to_vec();
                    changed[index].1 = &broken;
                    let data = project(&changed);
                    if data["partialFiles"].as_array().unwrap().is_empty() {
                        continue;
                    }
                    failures.extend(
                        counted(&data)
                            .into_iter()
                            // A cut `use crate::p::` still names the crate root.
                            .filter(|((_, target), _)| target != "src/lib.rs")
                            .filter(|(edge, count)| control.get(edge).is_none_or(|c| c < count))
                            .map(|edge| format!("{path} as {broken:?}: {edge:?}")),
                    );
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}: {failures:#?}", failures.len());
}

/// The two ways a source is skipped (#576), each with the size cap its capture uses: past
/// `--max-file-bytes`, and not UTF-8. Every other file of these checkouts is under the cap.
fn skipped_spellings(path: &str, source: &str) -> [(Vec<u8>, u64, &'static str); 2] {
    const CAP: u64 = 1024;
    let comment = if path.ends_with(".py") { "#" } else { "//" };
    let oversized = format!("{source}{comment} {}\n", "x".repeat(CAP as usize)).into_bytes();
    let mut latin1 = format!("{source}{comment} caf").into_bytes();
    latin1.extend_from_slice(b"\xe9\n");
    [(oversized, CAP, "oversized"), (latin1, CAP, "not_utf8")]
}

/// `files` with the file at `skipped` spelled as `bytes`.
fn with_bytes(
    files: &[(&'static str, &str)],
    skipped: &str,
    bytes: &[u8],
) -> Vec<(&'static str, Vec<u8>)> {
    files
        .iter()
        .map(|(path, text)| {
            let bytes = if *path == skipped {
                bytes
            } else {
                text.as_bytes()
            };
            (*path, bytes.to_vec())
        })
        .collect()
}

fn project_bytes(files: &[(&str, Vec<u8>)], cap: u64) -> Value {
    references::project(&snapshot_with(files, cap), &[], 5, &mut || Ok(()))
        .unwrap()
        .data
}

/// Skipping any one file of a competing-binding checkout, either way, only loses edges and
/// sites: a skipped file never proves a competing binding absent (#576, the #562/#575 rule).
#[test]
fn skipping_any_file_only_loses_edges() {
    let mut failures = Vec::new();
    for files in competing_checkouts() {
        let control = counted(&project_bytes(&with_bytes(files, "", b""), 1024));
        for (path, source) in files {
            for (bytes, cap, reason) in skipped_spellings(path, source) {
                let data = project_bytes(&with_bytes(files, path, &bytes), cap);
                let partial = data["partialFiles"].as_array().unwrap();
                assert_eq!(partial.len(), 1, "{path} {reason}: {partial:?}");
                assert_eq!(partial[0]["path"], *path);
                assert_eq!(partial[0]["reason"], reason);
                failures.extend(
                    counted(&data)
                        .into_iter()
                        .filter(|(edge, count)| control.get(edge).is_none_or(|c| c < count))
                        .map(|edge| format!("{path} {reason}: {edge:?}")),
                );
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Targets a skipped file could hide, per language: the readable control resolves elsewhere
/// or not at all, and so must each skipped spelling.
#[test]
fn a_skipped_file_never_proves_a_competing_binding_absent() {
    type Case = (
        &'static [(&'static str, &'static str)],
        &'static str,
        (&'static str, &'static str),
    );
    let cases: [Case; 6] = [
        // Rust: losing q's `f` must not leave p's glob alone.
        (
            &[
                ("src/lib.rs", "pub mod p; pub mod q; pub mod consumer;\n"),
                ("src/p.rs", "pub fn f() {}\n"),
                ("src/q.rs", "pub fn f() {}\n"),
                (
                    "src/consumer.rs",
                    "use crate::p::*; use crate::q::*; fn run() { f(); }\n",
                ),
            ],
            "src/q.rs",
            ("src/consumer.rs", "src/p.rs"),
        ),
        // Rust: a binary that wasn't read could own any module below it.
        (
            &[
                ("src/lib.rs", "mod x; mod y;\n"),
                ("src/x.rs", "fn run() { crate::y::f(); }\n"),
                ("src/y.rs", "pub fn f() {}\n"),
                (
                    "src/main.rs",
                    "mod x; mod y { pub fn f() {} } fn main() {}\n",
                ),
            ],
            "src/main.rs",
            ("src/x.rs", "src/y.rs"),
        ),
        // Java: an unread file could declare a second `p.Target`.
        (
            &[
                ("p/One.java", "package p; public class Target {}\n"),
                ("q/Two.java", "package p; public class Target {}\n"),
                ("c/Use.java", "package c; import p.Target; class Use {}\n"),
            ],
            "q/Two.java",
            ("c/Use.java", "p/One.java"),
        ),
        // Java: or a type that shadows a package.
        (
            &[
                ("pkg/Target.java", "package pkg; public class Target {}\n"),
                (
                    "c/Shadow.java",
                    "package c; class pkg { static class Target {} }\n",
                ),
                (
                    "c/Use.java",
                    "package c; class Use { pkg.Target target; }\n",
                ),
            ],
            "c/Shadow.java",
            ("c/Use.java", "pkg/Target.java"),
        ),
        // JavaScript: an unread module behind a star export could export the same name.
        (
            &[
                (
                    "barrel.js",
                    "export * from './p.js';\nexport * from './q.js';\n",
                ),
                ("p.js", "export const name = 1;\n"),
                ("q.js", "export const name = 2;\n"),
                ("use.js", "import { name } from './barrel.js';\nname;\n"),
            ],
            "q.js",
            ("use.js", "p.js"),
        ),
        // Python: the same through star imports.
        (
            &[
                ("barrel.py", "from p import *\nfrom q import *\n"),
                ("p.py", "name = 1\n"),
                ("q.py", "name = 2\n"),
                ("use.py", "from barrel import name\n"),
            ],
            "q.py",
            ("use.py", "p.py"),
        ),
    ];
    for (files, skipped, (from, to)) in cases {
        let control = outcome(files).0;
        assert!(!has(&control, from, to), "{skipped}: {control:?}");
        let source = files.iter().find(|(path, _)| *path == skipped).unwrap().1;
        for (bytes, cap, reason) in skipped_spellings(skipped, source) {
            let data = project_bytes(&with_bytes(files, skipped, &bytes), cap);
            let edges: Vec<_> = counted(&data).into_keys().collect();
            assert!(!has(&edges, from, to), "{skipped} {reason}: {edges:?}");
            for edge in &edges {
                assert!(control.contains(edge), "{skipped} {reason}: {edge:?}");
            }
        }
    }
    // A Java file that wasn't read could be in any package, so nothing falls back to the
    // standard library either.
    let files: &[(&str, &str)] = &[
        (
            "Hidden.java",
            "package javax.swing; public class Local {}\n",
        ),
        (
            "app/Use.java",
            "package app; import javax.swing.*; class Use { Local local; }\n",
        ),
    ];
    for (bytes, cap, reason) in skipped_spellings(files[0].0, files[0].1) {
        let data = project_bytes(&with_bytes(files, "Hidden.java", &bytes), cap);
        assert!(
            counted(&data)
                .keys()
                .all(|(from, _)| from != "app/Use.java"),
            "{reason}: {data}"
        );
        assert!(
            !data["unresolved"].as_array().unwrap().is_empty(),
            "{reason}"
        );
    }
}

/// A skipped file has no sites of its own, and the rest of the checkout is served.
#[test]
fn a_skipped_file_is_partial_and_the_rest_of_the_checkout_is_served() {
    let files: &[(&str, &str)] = &[
        ("src/lib.rs", "pub mod ok; pub mod other; pub mod gone;\n"),
        ("src/ok.rs", "pub fn run() { crate::other::run(); }\n"),
        ("src/other.rs", "pub fn run() {}\n"),
        ("src/gone.rs", "pub fn run() { crate::other::run(); }\n"),
        ("a.py", "import b\n"),
        ("b.py", "VALUE = 1\n"),
        ("gone.py", "import b\n"),
        ("a.js", "import './b.js';\n"),
        ("b.js", "export const value = 1;\n"),
        ("gone.js", "import './b.js';\n"),
        ("p/A.java", "package p; import q.B; class A {}\n"),
        ("q/B.java", "package q; public class B {}\n"),
        ("p/Gone.java", "package p; import q.B; class Gone {}\n"),
    ];
    for (path, source) in files.iter().filter(|(path, _)| path.contains("one")) {
        for (bytes, cap, reason) in skipped_spellings(path, source) {
            let data = project_bytes(&with_bytes(files, path, &bytes), cap);
            assert_eq!(data["partialFiles"][0]["path"], *path, "{reason}");
            assert_eq!(data["partialFiles"][0]["reason"], reason);
            assert!(
                data["limitations"].to_string().contains("--max-file-bytes"),
                "{reason}"
            );
            let edges: Vec<_> = counted(&data).into_keys().collect();
            for (from, to) in [
                ("src/ok.rs", "src/other.rs"),
                ("a.py", "b.py"),
                ("a.js", "b.js"),
                ("p/A.java", "q/B.java"),
            ] {
                // An unread Java file could be in any package, with a second `q.B`, so the
                // Java of its source set stays unknown, as for a broken file that spells
                // `package` (#575).
                if path.ends_with(".java") && from.ends_with(".java") {
                    assert!(!has(&edges, from, to), "{path} {reason}: {edges:?}");
                    continue;
                }
                assert!(
                    has(&edges, from, to),
                    "{path} {reason}: {from} -> {to}: {edges:?}"
                );
            }
            assert!(edges.iter().all(|(from, _)| from != path), "{edges:?}");
        }
    }
}

/// Production edges and unresolved sites, for comparing a shallow and a deep spelling.
fn outcome(files: &[(&str, &str)]) -> (Vec<(String, String)>, usize) {
    let input = snapshot(files);
    let data = references::project(&input, &[], 5, &mut || Ok(()))
        .unwrap()
        .data;
    let mut edges: Vec<_> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            (
                edge["source"]["path"].as_str().unwrap().to_owned(),
                edge["target"]["path"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    edges.sort();
    (edges, data["unresolved"].as_array().unwrap().len())
}

#[test]
fn a_rust_import_past_the_bound_never_lets_a_wildcard_win() {
    let target = |depth: usize| {
        let consumer = format!(
            "use crate::p::*; use {}crate::q as foo{}; fn run() {{ foo::f(); }}\n",
            "{".repeat(depth),
            "}".repeat(depth)
        );
        outcome(&[
            ("src/lib.rs", "mod p; mod q; mod consumer;\n"),
            ("src/p.rs", "pub mod foo { pub fn f() {} }\n"),
            ("src/q.rs", "pub fn f() {}\n"),
            ("src/consumer.rs", consumer.as_str()),
        ])
        .0
    };
    let wrong = ("src/consumer.rs".to_owned(), "src/p.rs".to_owned());
    let right = ("src/consumer.rs".to_owned(), "src/q.rs".to_owned());
    assert!(target(2).contains(&right));
    assert!(!target(2).contains(&wrong));
    assert!(!target(130).contains(&wrong), "{:?}", target(130));
}

#[test]
fn a_java_import_past_the_bound_keeps_the_type_root_unknown() {
    let edges = |depth: usize| {
        let package = "a.".repeat(depth);
        let path = format!("{}Outer.java", package.replace('.', "/"));
        let outer = format!(
            "package {};\npublic class Outer {{ public static class pkg {{ public static class Target {{}} }} }}\n",
            package.trim_end_matches('.')
        );
        let consumer =
            format!("import static {package}Outer.pkg;\nclass Use {{ pkg.Target value; }}\n");
        outcome(&[
            (path.as_str(), outer.as_str()),
            ("pkg/Target.java", "package pkg;\npublic class Target {}\n"),
            ("Use.java", consumer.as_str()),
        ])
        .0
    };
    let wrong = ("Use.java".to_owned(), "pkg/Target.java".to_owned());
    assert!(!edges(2).contains(&wrong));
    assert!(!edges(140).contains(&wrong), "{:?}", edges(140));
}

#[test]
fn a_java_package_past_the_bound_leaves_its_own_names_unknown() {
    let deep = format!(
        "package {};\nclass Use {{ pkg.Target value; }}\nclass pkg {{ static class Target {{}} }}\n",
        ["a"; 140].join(".")
    );
    let (edges, _) = outcome(&[
        ("pkg/Target.java", "package pkg;\npublic class Target {}\n"),
        ("Use.java", deep.as_str()),
    ]);
    assert!(
        edges.iter().all(|(_, target)| target != "pkg/Target.java"),
        "{edges:?}"
    );
}

#[test]
fn a_binding_past_the_bound_never_lets_a_star_export_win() {
    // A deep explicit export shadows the star's name, as a shallow one does.
    let target = |depth: usize| {
        let barrel = format!(
            "export * from './p.js';\nexport const {}name{} = [];\n",
            "[".repeat(depth),
            "]".repeat(depth)
        );
        outcome(&[
            ("barrel.js", barrel.as_str()),
            ("p.js", "export const name = 1;\n"),
            ("use.js", "import { name } from './barrel.js';\nname;\n"),
        ])
    };
    let wrong = ("barrel.js".to_owned(), "p.js".to_owned());
    assert_eq!(target(2).0.contains(&wrong), target(130).0.contains(&wrong));

    let target = |depth: usize| {
        let module = format!(
            "from p import *\n{}name{} = 1\n",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        outcome(&[
            ("a.py", module.as_str()),
            ("p.py", "name = 1\n"),
            ("use.py", "from a import name\n"),
        ])
    };
    let shallow = target(2);
    let deep = target(130);
    assert!(
        !deep
            .0
            .iter()
            .any(|(source, target)| source == "use.py" && target == "p.py")
            || shallow
                .0
                .iter()
                .any(|(source, target)| source == "use.py" && target == "p.py"),
        "{shallow:?} {deep:?}"
    );

    // A Python import nested past the bound shadows a star the same way.
    let target = |depth: usize| {
        let nest: String = (0..depth)
            .map(|level| format!("{}if x:\n", " ".repeat(level)))
            .collect();
        let module = format!(
            "from p import *\n{nest}{}from q import name\n",
            " ".repeat(depth)
        );
        outcome(&[
            ("a.py", module.as_str()),
            ("p.py", "name = 1\n"),
            ("q.py", "name = 2\n"),
            ("use.py", "from a import name\n"),
        ])
    };
    let wrong = ("use.py".to_owned(), "p.py".to_owned());
    assert!(!target(130).0.contains(&wrong), "{:?}", target(130));
}

#[test]
fn a_rust_import_past_the_bound_leaves_an_explicit_duplicate_unknown() {
    let run = |depth: usize| {
        let consumer = format!(
            "use crate::p as foo;\nuse {}crate::q as foo{};\npub fn run() {{ foo::f(); }}\n",
            "{".repeat(depth),
            "}".repeat(depth)
        );
        let input = snapshot(&[
            ("src/lib.rs", "pub mod p; pub mod q; pub mod consumer;\n"),
            ("src/p.rs", "pub fn f() {}\n"),
            ("src/q.rs", "pub fn f() {}\n"),
            ("src/consumer.rs", consumer.as_str()),
        ]);
        let data = references::project(&input, &[], 5, &mut || Ok(()))
            .unwrap()
            .data;
        let proved = data["production"].as_array().unwrap().iter().any(|edge| {
            edge["target"]["path"] == "src/p.rs"
                && edge["sites"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|site| site["spelling"] == "foo::f")
        });
        let unknown = data["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["site"]["spelling"] == "foo::f");
        (proved, unknown)
    };
    assert_eq!(run(2), (false, true));
    assert_eq!(run(130), (false, true));
}

/// The sites of `source` that reached `target`, by spelling.
fn mapped_spellings<'a>(data: &'a Value, source: &str, target: &str) -> Vec<&'a str> {
    let mut spellings: Vec<_> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["source"]["path"] == source && pair["target"]["path"] == target)
        .flat_map(|pair| pair["sites"].as_array().unwrap())
        .map(|site| site["spelling"].as_str().unwrap())
        .collect();
    spellings.sort_unstable();
    spellings
}
fn unresolved_spellings(data: &Value) -> Vec<&str> {
    let mut spellings: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["site"]["spelling"].as_str().unwrap())
        .collect();
    spellings.sort_unstable();
    spellings
}

/// `input` with a captured root `Cargo.toml` of these bytes.
fn with_cargo_manifest(input: Snapshot, manifest: &str) -> Snapshot {
    with_cargo_manifest_at(input, "Cargo.toml", manifest)
}
fn with_cargo_manifest_at(mut input: Snapshot, path: &str, manifest: &str) -> Snapshot {
    let source_set_id = input.documents[0].key.source_set_id.clone();
    input.manifests.push(references::external::ManifestInput {
        source_set_id,
        native_revision_id: "selected-native-revision".into(),
        dependency_hash: "captured-dependencies".into(),
        path: path.into(),
        content_hash: Some(hex::encode(Sha256::digest(manifest.as_bytes()))),
        bytes: Some(manifest.as_bytes().to_vec()),
    });
    input
}
const EDITION_2021: &str = "[package]\nname = 'fixture'\nversion = '0.1.0'\nedition = '2021'\n";

/// A module re-exporting an item that shares its child module's name (`mod parse; pub use
/// parse::parse;`) asks for the prefix `parse` while binding `parse`. That used to leave the
/// child module's name unknown, and with it every item re-exported from that child. In a
/// crate of edition 2018 or later, literal or inherited, the prefix is the child module,
/// also when the crate root has a module and a function of that name.
#[test]
fn references_rust_reexport_sharing_its_modules_name_keeps_the_final_owner() {
    for manifest in [
        EDITION_2021,
        "[package]\nname = 'fixture'\nversion = '0.1.0'\nedition = '2018'\n",
        "[package]\nname = 'fixture'\nversion = '0.1.0'\nedition.workspace = true\n\
         [workspace.package]\nedition = '2024'\n",
    ] {
        let input = with_cargo_manifest(
            snapshot(&[
                (
                    "src/lib.rs",
                    "mod parent; mod caller; mod globber; fn same() {} \
                     mod same { pub fn same() {} }",
                ),
                (
                    "src/parent.rs",
                    "mod same; mod other; mod listed; mod selfish;\n\
                     pub use same::same;\n\
                     pub use other::differs;\n\
                     pub(crate) use listed::{listed, second, Third};\n\
                     pub use self::selfish::selfish;\n",
                ),
                ("src/parent/same.rs", "pub fn same() {}"),
                // A decoy of the same name in a sibling module; the crate root has two more.
                (
                    "src/parent/other.rs",
                    "pub fn differs() {} pub fn same() {}",
                ),
                (
                    "src/parent/listed.rs",
                    "pub fn listed() {} pub fn second() {} pub struct Third;",
                ),
                ("src/parent/selfish.rs", "pub fn selfish() {}"),
                (
                    "src/caller.rs",
                    "pub fn user() {\n\
                     crate::parent::same();\n\
                     crate::parent::differs();\n\
                     crate::parent::listed();\n\
                     crate::parent::second();\n\
                     let _ = crate::parent::Third;\n\
                     crate::parent::selfish();\n\
                     }",
                ),
                (
                    "src/globber.rs",
                    "use crate::parent::*; pub fn user() { same(); second(); }",
                ),
            ]),
            manifest,
        );
        let data = project(&input);
        assert_eq!(unresolved_spellings(&data), Vec::<&str>::new(), "{data}");
        for (target, spellings) in [
            ("src/parent/same.rs", vec!["crate::parent::same"]),
            ("src/parent/other.rs", vec!["crate::parent::differs"]),
            (
                "src/parent/listed.rs",
                vec![
                    "crate::parent::Third",
                    "crate::parent::listed",
                    "crate::parent::second",
                ],
            ),
            ("src/parent/selfish.rs", vec!["crate::parent::selfish"]),
        ] {
            assert_eq!(
                mapped_spellings(&data, "src/caller.rs", target),
                spellings,
                "{target}"
            );
        }
        assert!(!has_edge(&data, "src/caller.rs", "src/lib.rs"));
        assert!(!has_edge(&data, "src/caller.rs", "src/parent.rs"));
        // The re-exporting imports themselves, and a glob over the re-exporting module.
        assert_eq!(
            mapped_spellings(&data, "src/parent.rs", "src/parent/same.rs"),
            ["same::same"]
        );
        assert_eq!(
            mapped_spellings(&data, "src/parent.rs", "src/parent/listed.rs"),
            ["Third", "listed", "second"]
        );
        assert!(has_edge(&data, "src/globber.rs", "src/parent/same.rs"));
        assert!(has_edge(&data, "src/globber.rs", "src/parent/listed.rs"));
        assert!(!has_edge(&data, "src/globber.rs", "src/parent/other.rs"));
    }
}

/// In edition 2015 a `use` path starts at the crate root, so `pub use same::same;` inside
/// `parent` names the root's `same::same`, not the child's. This crate compiles under both
/// editions and means a different function in each. The child is chosen only when the
/// manifest proves edition 2018 or later; every other crate keeps the unknown answer, and
/// neither function is chosen for it.
#[test]
fn references_rust_reexport_sharing_a_name_stays_unknown_without_a_proved_edition() {
    let files = [
        ("src/lib.rs", "mod same; mod parent; mod caller;"),
        ("src/same.rs", "pub fn same() -> u8 { 1 }"),
        ("src/parent.rs", "mod same;\npub use same::same;"),
        ("src/parent/same.rs", "pub fn same() -> bool { false }"),
        (
            "src/caller.rs",
            "pub fn selected() { let _ = crate::parent::same(); }",
        ),
    ];
    let package = "[package]\nname = 'fixture'\nversion = '0.1.0'\n";
    for (case, manifest) in [
        ("no manifest", None),
        ("no edition key, so 2015", Some(package.to_owned())),
        ("edition 2015", Some(format!("{package}edition = '2015'\n"))),
        (
            "an edition this catalog does not know",
            Some(format!("{package}edition = '2099'\n")),
        ),
        (
            "inherited, with nothing to inherit",
            Some(format!("{package}edition.workspace = true\n")),
        ),
        (
            "inherited 2015",
            Some(format!(
                "{package}edition.workspace = true\n[workspace.package]\nedition = '2015'\n"
            )),
        ),
        (
            "a library target with its own edition",
            Some(format!(
                "{package}edition = '2021'\n[lib]\nedition = '2015'\n"
            )),
        ),
        ("a manifest that is not TOML", Some("[package".to_owned())),
        // Valid for Cargo: the example compiles the library's root file as edition 2015.
        (
            "an example target with its own edition over the library root",
            Some(format!(
                "{package}edition = '2021'\n[[example]]\nname = 'old'\nedition = '2015'\n\
                 path = 'src/lib.rs'\ncrate-type = ['lib']\n"
            )),
        ),
        (
            "an example target with its own edition and no path",
            Some(format!(
                "{package}edition = '2021'\n[[example]]\nname = 'old'\nedition = '2021'\n"
            )),
        ),
        (
            "a binary target with its own edition",
            Some(format!(
                "{package}edition = '2021'\n[[bin]]\nname = 'old'\nedition = '2015'\n\
                 path = 'src/lib.rs'\n"
            )),
        ),
        (
            "a test target with its own edition",
            Some(format!(
                "{package}edition = '2021'\n[[test]]\nname = 'old'\nedition = '2015'\n\
                 path = 'src/lib.rs'\n"
            )),
        ),
        (
            "a bench target with its own edition",
            Some(format!(
                "{package}edition = '2021'\n[[bench]]\nname = 'old'\nedition = '2015'\n\
                 path = 'src/lib.rs'\n"
            )),
        ),
        (
            "an unstable Cargo feature list",
            Some(format!(
                "cargo-features = ['edition2027']\n{package}edition = '2024'\n"
            )),
        ),
        (
            "an edition that is not a string",
            Some(format!("{package}edition = 2021\n")),
        ),
    ] {
        let mut input = snapshot(&files);
        if let Some(manifest) = &manifest {
            input = with_cargo_manifest(input, manifest);
        }
        let data = project(&input);
        assert!(
            unresolved_spellings(&data).contains(&"crate::parent::same"),
            "{case}: {data}"
        );
        for target in ["src/parent/same.rs", "src/same.rs"] {
            assert!(
                !has_edge(&data, "src/caller.rs", target),
                "{case}: {target}"
            );
        }
    }
    let data = project(&with_cargo_manifest(snapshot(&files), EDITION_2021));
    assert_eq!(
        mapped_spellings(&data, "src/caller.rs", "src/parent/same.rs"),
        ["crate::parent::same"]
    );
    assert!(!has_edge(&data, "src/caller.rs", "src/same.rs"));
    // A target without an edition of its own takes the package's, also over the same file.
    let data = project(&with_cargo_manifest(
        snapshot(&files),
        &format!(
            "{EDITION_2021}[[example]]\nname = 'same'\npath = 'src/lib.rs'\ncrate-type = ['lib']\n"
        ),
    ));
    assert_eq!(
        mapped_spellings(&data, "src/caller.rs", "src/parent/same.rs"),
        ["crate::parent::same"]
    );
    // Another package of the checkout, member or not, that names the root file as one of
    // its targets compiles it under its own edition.
    // That holds for a library path and for a custom-build path (`build = "../src/lib.rs"`
    // in a 2015 package, which Cargo accepts).
    for (case, nested_manifest) in [
        (
            "library path",
            "[package]\nname = 'old'\nversion = '0.1.0'\n[lib]\npath = '../src/lib.rs'\n",
        ),
        (
            "custom-build path",
            "[package]\nname = 'old'\nversion = '0.1.0'\nedition = '2015'\n\
             build = '../src/lib.rs'\n",
        ),
        // An absolute path cannot be related to a file of the checkout, so it may be this one.
        (
            "absolute library path",
            "[package]\nname = 'old'\nversion = '0.1.0'\nedition = '2015'\n\
             [lib]\npath = '/checkout/src/lib.rs'\n",
        ),
        (
            "absolute custom-build path",
            "[package]\nname = 'old'\nversion = '0.1.0'\nedition = '2015'\n\
             build = '/checkout/src/lib.rs'\n",
        ),
    ] {
        let input = with_cargo_manifest_at(
            with_cargo_manifest(snapshot(&files), EDITION_2021),
            "old/Cargo.toml",
            nested_manifest,
        );
        let data = project(&input);
        assert!(
            unresolved_spellings(&data).contains(&"crate::parent::same"),
            "{case}: {data}"
        );
        assert!(
            !has_edge(&data, "src/caller.rs", "src/parent/same.rs"),
            "{case}"
        );
        assert!(!has_edge(&data, "src/caller.rs", "src/same.rs"), "{case}");
    }
    // A nested package that claims other files leaves the root proved.
    let data = project(&with_cargo_manifest_at(
        with_cargo_manifest(snapshot(&files), EDITION_2021),
        "old/Cargo.toml",
        "[package]\nname = 'old'\nversion = '0.1.0'\nedition = '2015'\nbuild = 'make.rs'\n",
    ));
    assert_eq!(
        mapped_spellings(&data, "src/caller.rs", "src/parent/same.rs"),
        ["crate::parent::same"]
    );
}

/// A package compiles the `build.rs` beside its manifest as a build script under its own
/// edition, with no key that says so. Here that file is also the library root of a 2021
/// workspace member, so the 2015 root package and the member compile the same crate root
/// and mean different functions. In a virtual workspace only the member compiles it.
#[test]
fn references_rust_reexport_sharing_a_name_stays_unknown_over_a_conventional_build_script() {
    let files = [
        ("build.rs", "mod same; mod parent; mod caller; fn main() {}"),
        ("same.rs", "pub fn same() -> u8 { 1 }"),
        ("parent.rs", "mod same;\npub use same::same;"),
        ("parent/same.rs", "pub fn same() -> bool { false }"),
        (
            "caller.rs",
            "pub fn selected() { let _ = crate::parent::same(); }",
        ),
    ];
    let member = "[package]\nname = 'member'\nversion = '0.1.0'\nedition = '2021'\n\
                  [lib]\npath = '../build.rs'\n";
    let workspace = "[workspace]\nmembers = ['member']\n";
    let project_with = |root: &str| {
        project(&with_cargo_manifest_at(
            with_cargo_manifest(snapshot(&files), root),
            "member/Cargo.toml",
            member,
        ))
    };
    for (case, package) in [
        ("edition 2015", "edition = '2015'\n"),
        ("no edition key", ""),
        (
            "build script switched off",
            "edition = '2015'\nbuild = false\n",
        ),
    ] {
        let data = project_with(&format!(
            "[package]\nname = 'root'\nversion = '0.1.0'\n{package}{workspace}"
        ));
        assert!(
            unresolved_spellings(&data).contains(&"crate::parent::same"),
            "{case}: {data}"
        );
        for target in ["parent/same.rs", "same.rs"] {
            assert!(!has_edge(&data, "caller.rs", target), "{case}: {target}");
        }
    }
    let data = project_with(workspace);
    assert_eq!(
        mapped_spellings(&data, "caller.rs", "parent/same.rs"),
        ["crate::parent::same"],
        "{data}"
    );
}

/// In a crate of a proved edition, only the scope's own single, unconditional `mod` proves
/// the prefix on such a re-entry. A prefix bound any other way keeps the unknown answer,
/// and no decoy is chosen.
#[test]
fn references_rust_reexport_sharing_a_name_stays_unknown_without_a_proved_module() {
    let call = "pub fn user() { crate::parent::same(); }";
    for (case, parent, extra) in [
        (
            "conditional module",
            "#[cfg(feature = \"x\")] mod same; pub use same::same;",
            None,
        ),
        (
            "prefix bound by a named import",
            "use crate::elsewhere::same; pub use same::same;",
            Some(("src/elsewhere.rs", "pub mod same { pub fn same() {} }")),
        ),
        (
            "prefix bound by a glob import",
            "use crate::elsewhere::*; pub use same::same;",
            Some(("src/elsewhere.rs", "pub mod same { pub fn same() {} }")),
        ),
        // A recorded limit (owner ruling 2026-11-17, docs/rules.md).
        (
            "glob re-export of the same-named item",
            "mod same; pub use same::*;",
            None,
        ),
        (
            "module only a macro could declare",
            "declare_module!(same); pub use same::same;",
            None,
        ),
        (
            "parser error in the re-exporting file",
            "mod same; pub use same::same; fn broken( {",
            None,
        ),
    ] {
        let mut files = vec![
            (
                "src/lib.rs",
                "mod parent; mod caller; mod elsewhere; fn same() {}",
            ),
            ("src/parent.rs", parent),
            ("src/parent/same.rs", "pub fn same() {}"),
            ("src/caller.rs", call),
        ];
        files.push(extra.unwrap_or(("src/elsewhere.rs", "pub fn same() {}")));
        let data = project(&with_cargo_manifest(snapshot(&files), EDITION_2021));
        assert!(
            unresolved_spellings(&data).contains(&"crate::parent::same"),
            "{case}: {data}"
        );
        for target in ["src/parent/same.rs", "src/elsewhere.rs", "src/lib.rs"] {
            assert!(
                !has_edge(&data, "src/caller.rs", target),
                "{case}: {target}"
            );
        }
    }
}

/// The crate of #1166: in edition 2015 the `use` path `other::differs` inside `parent`
/// starts at the crate root and names the root's `other::differs`; from edition 2018 it
/// starts in `parent` and names the child's. The crate compiles under both.
const ROOT_AND_CHILD_BIND_OTHER: [(&str, &str); 5] = [
    ("src/lib.rs", "mod other; mod parent; mod caller;"),
    ("src/other.rs", "pub fn differs() -> u8 { 1 }"),
    ("src/parent.rs", "mod other;\npub use other::differs;"),
    ("src/parent/other.rs", "pub fn differs() -> bool { false }"),
    (
        "src/caller.rs",
        "pub fn selected() { let _ = crate::parent::differs(); }",
    ),
];
const PACKAGE: &str = "[package]\nname = 'fixture'\nversion = '0.1.0'\n";

/// Asserts that neither reading of `other::differs` in `parent` is chosen.
fn assert_neither_reading(data: &Value, case: &str) {
    let unresolved = unresolved_spellings(data);
    for spelling in ["crate::parent::differs", "other::differs"] {
        assert!(unresolved.contains(&spelling), "{case}: {spelling}: {data}");
    }
    for (source, target) in [
        ("src/caller.rs", "src/parent/other.rs"),
        ("src/caller.rs", "src/other.rs"),
        ("src/parent.rs", "src/parent/other.rs"),
        ("src/parent.rs", "src/other.rs"),
    ] {
        assert!(
            !has_edge(data, source, target),
            "{case}: {source} -> {target}"
        );
    }
}

/// A crate whose manifest does not prove edition 2018 or later may be of edition 2015, and
/// there the root's `mod other` answers the `use` path in `parent`. Both readings exist, so
/// neither is chosen: the path is unknown, not the child's module (#1166).
#[test]
fn references_rust_2015_use_path_the_crate_root_also_binds_stays_unknown() {
    for (case, manifest) in [
        ("edition 2015", Some(format!("{PACKAGE}edition = '2015'\n"))),
        ("no edition key, so 2015", Some(PACKAGE.to_owned())),
        ("no captured manifest", None),
    ] {
        let mut input = snapshot(&ROOT_AND_CHILD_BIND_OTHER);
        if let Some(manifest) = &manifest {
            input = with_cargo_manifest(input, manifest);
        }
        assert_neither_reading(&project(&input), case);
    }
}

/// The crate root binds `other` by something other than a module, or may bind it: a renamed
/// `extern crate`, a named import, a glob or a macro. A 2015 crate reads the root's binding,
/// so the child's module is not chosen; with a glob or a macro whether the root binds the
/// name is not known, and the answer is unknown too.
#[test]
fn references_rust_2015_use_path_stays_unknown_whatever_binds_it_at_the_crate_root() {
    let manifest = format!("{PACKAGE}edition = '2015'\n");
    for (case, root, extra) in [
        (
            "renamed extern crate",
            "extern crate dep as other; mod parent; mod caller;",
            None,
        ),
        (
            "named import",
            "mod elsewhere; use elsewhere::other; mod parent; mod caller;",
            Some(("src/elsewhere.rs", "pub mod other { pub fn differs() {} }")),
        ),
        (
            "glob import",
            "mod elsewhere; use elsewhere::*; mod parent; mod caller;",
            Some(("src/elsewhere.rs", "pub fn unrelated() {}")),
        ),
        (
            "macro invocation",
            "declare_modules!(); mod parent; mod caller;",
            None,
        ),
    ] {
        let mut files = ROOT_AND_CHILD_BIND_OTHER.to_vec();
        files[0] = ("src/lib.rs", root);
        files.retain(|(path, _)| *path != "src/other.rs");
        files.extend(extra);
        let data = project(&with_cargo_manifest(snapshot(&files), &manifest));
        assert_neither_reading(&data, case);
    }
}

/// Where the manifest proves edition 2018 or later, the `use` path starts in its own module
/// and names the child's `other::differs`, as before.
#[test]
fn references_rust_2018_use_path_names_its_own_modules_child() {
    for edition in ["2018", "2021", "2024"] {
        let manifest = format!("{PACKAGE}edition = '{edition}'\n");
        let data = project(&with_cargo_manifest(
            snapshot(&ROOT_AND_CHILD_BIND_OTHER),
            &manifest,
        ));
        assert_eq!(unresolved_spellings(&data), Vec::<&str>::new(), "{edition}");
        assert_eq!(
            mapped_spellings(&data, "src/caller.rs", "src/parent/other.rs"),
            ["crate::parent::differs"],
            "{edition}"
        );
        assert_eq!(
            mapped_spellings(&data, "src/parent.rs", "src/parent/other.rs"),
            ["other::differs"],
            "{edition}"
        );
        assert!(
            !has_edge(&data, "src/caller.rs", "src/other.rs"),
            "{edition}"
        );
    }
}

/// When the crate root binds nothing named `other`, a 2015 crate could not compile the
/// root's reading, so the readings cannot differ and the child's module is chosen, as before.
/// The same holds for a manifest that is not captured.
#[test]
fn references_rust_2015_use_path_the_crate_root_does_not_bind_resolves_as_before() {
    let mut files = ROOT_AND_CHILD_BIND_OTHER.to_vec();
    files[0] = ("src/lib.rs", "mod parent; mod caller;");
    files.retain(|(path, _)| *path != "src/other.rs");
    for (case, manifest) in [
        ("edition 2015", Some(format!("{PACKAGE}edition = '2015'\n"))),
        ("no captured manifest", None),
    ] {
        let mut input = snapshot(&files);
        if let Some(manifest) = &manifest {
            input = with_cargo_manifest(input, manifest);
        }
        let data = project(&input);
        assert_eq!(unresolved_spellings(&data), Vec::<&str>::new(), "{case}");
        assert_eq!(
            mapped_spellings(&data, "src/caller.rs", "src/parent/other.rs"),
            ["crate::parent::differs"],
            "{case}"
        );
    }
}

/// In the crate root's own scope both editions start a `use` path at the crate root, and so
/// do they in a block of the root module that does not bind the name itself: the root's
/// `other::differs` is chosen in a 2015 crate, as before.
#[test]
fn references_rust_2015_use_path_in_the_crate_root_module_resolves_as_before() {
    let files = [
        (
            "src/lib.rs",
            "mod other; mod caller; pub use other::differs;\n\
             pub fn local() -> u8 { use other::differs as inner; inner() }",
        ),
        ("src/other.rs", "pub fn differs() -> u8 { 1 }"),
        (
            "src/caller.rs",
            "pub fn selected() { let _ = crate::differs(); }",
        ),
    ];
    let data = project(&with_cargo_manifest(
        snapshot(&files),
        &format!("{PACKAGE}edition = '2015'\n"),
    ));
    assert_eq!(unresolved_spellings(&data), Vec::<&str>::new(), "{data}");
    assert_eq!(
        mapped_spellings(&data, "src/caller.rs", "src/other.rs"),
        ["crate::differs"]
    );
    assert_eq!(
        mapped_spellings(&data, "src/lib.rs", "src/other.rs"),
        ["other::differs", "other::differs as inner"]
    );
}

/// A 2015 crate root binds `std` to the standard library, as the 2018 extern prelude does, so
/// a `use std::...` in a child module keeps its standard library target. A child that binds
/// `std` itself has the 2018 reading only, which a 2015 crate does not take: unknown.
#[test]
fn references_rust_2015_use_path_through_the_crate_roots_own_extern_crate() {
    let files = [
        (
            "src/lib.rs",
            "#![deny(missing_docs)] mod plain; mod shadowing;",
        ),
        ("src/plain.rs", "use std::fmt::Display;"),
        (
            "src/shadowing.rs",
            "mod std { pub mod fmt { pub trait Display {} } }\nuse std::fmt::Display;",
        ),
    ];
    let data = project(&with_cargo_manifest(
        snapshot(&files),
        &format!("{PACKAGE}edition = '2015'\n"),
    ));
    let standard: Vec<_> = data["production"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pair| pair["target"]["standardLibrary"] == true)
        .map(|pair| pair["source"]["path"].as_str().unwrap())
        .collect();
    assert_eq!(standard, ["src/plain.rs"], "{data}");
    assert_eq!(unresolved_spellings(&data), ["std::fmt::Display"], "{data}");
    assert!(!has_edge(&data, "src/shadowing.rs", "src/shadowing.rs"));
}

/// A 2015 crate root that binds a dependency's name to its own module reads a `use` path of
/// that name in a child module as that module, not as the dependency: unknown, where the
/// 2018 reading would name the package. With `extern crate dep;` at the root both readings
/// name the package.
#[test]
fn references_rust_2015_use_path_of_a_dependency_name_the_crate_root_binds() {
    let manifest = format!("{PACKAGE}edition = '2015'\n[dependencies]\ndep = '1'\n");
    let packages = |data: &Value| -> Vec<String> {
        data["production"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pair| pair["target"]["kind"] == "externalPackage")
            .map(|pair| pair["target"]["package"].as_str().unwrap().to_owned())
            .collect()
    };
    let files = |root| {
        snapshot(&[
            ("src/lib.rs", root),
            ("src/dep.rs", "pub fn item() {}"),
            ("src/child.rs", "use dep::item;"),
        ])
    };
    let data = project(&with_cargo_manifest(
        files("mod dep; mod child;"),
        &manifest,
    ));
    assert_eq!(packages(&data), Vec::<String>::new(), "{data}");
    assert_eq!(unresolved_spellings(&data), ["dep::item"], "{data}");
    assert!(!has_edge(&data, "src/child.rs", "src/dep.rs"));
    let data = project(&with_cargo_manifest(
        files("extern crate dep; mod child;"),
        &manifest,
    ));
    assert_eq!(packages(&data), ["dep"], "{data}");
}

/// Owner ruling 2026-11-17 (attribute follow-up): `#[tokio::main]`, `#[tokio::test]` and
/// `#[async_trait]` keep their scope transparent only when their path is proved to reach the
/// macro's own Cargo package and the item is one the expansion is read for; any failed proof
/// reads the attribute as before, as a macro that could bind any name. Each row: why, the
/// manifest's dependencies, the crate root's source (it globs `run` from `store`), and
/// whether `run()` in `f` then maps.
#[test]
fn references_rust_known_attribute_macros_need_their_package_proved() {
    let tokio = "tokio = { version = '1', features = ['full'] }\n";
    let async_trait = "async-trait = '0.1'\n";
    let glob = "mod store; use store::*; fn f() { run(); }\n";
    let cases: &[(&str, &str, String, bool)] = &[
        (
            "tokio::main",
            tokio,
            format!("{glob}#[tokio::main] async fn main() {{}}"),
            true,
        ),
        (
            "tokio::test",
            tokio,
            format!("{glob}#[tokio::test] async fn t() {{}}"),
            true,
        ),
        (
            "tokio::test with arguments",
            tokio,
            format!(
                "{glob}#[tokio::test(flavor = \"multi_thread\", worker_threads = 2)] async fn t() {{}}"
            ),
            true,
        ),
        (
            "leading ::",
            tokio,
            format!("{glob}#[::tokio::main] async fn main() {{}}"),
            true,
        ),
        (
            "no tokio dependency",
            "",
            format!("{glob}#[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "renamed package",
            "tokio = { package = 'tokio-fork', version = '1' }\n",
            format!("{glob}#[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "tokio renamed to another name",
            "my_tokio = { package = 'tokio', version = '1' }\n",
            format!("{glob}#[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "workspace-inherited dependency is not proved",
            "tokio = { workspace = true }\n",
            format!("{glob}#[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "path dependency is not proved",
            "tokio = { path = '../tokio' }\n",
            format!("{glob}#[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "a local module named tokio",
            tokio,
            format!("{glob}mod tokio {{}} #[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "an import named tokio",
            tokio,
            format!("{glob}use store as tokio; #[tokio::main] async fn main() {{}}"),
            false,
        ),
        (
            "not a function",
            tokio,
            format!("{glob}#[tokio::main] struct S;"),
            false,
        ),
        (
            "an inner attribute tokio-macros lifts",
            tokio,
            format!("{glob}#[tokio::main] async fn main() {{ #![allow(unused)] }}"),
            false,
        ),
        (
            "an inner attribute under tokio::test",
            tokio,
            format!("{glob}#[tokio::test] async fn t() {{ #![cfg(unix)] }}"),
            false,
        ),
        (
            "another name",
            tokio,
            format!("{glob}#[tokio::mainly] async fn main() {{}}"),
            false,
        ),
        (
            "async_trait imported",
            async_trait,
            format!(
                "{glob}use async_trait::async_trait; trait T {{}} struct S; #[async_trait] impl T for S {{}}"
            ),
            true,
        ),
        (
            "async_trait(?Send) imported",
            async_trait,
            format!(
                "{glob}use async_trait::async_trait; #[async_trait(?Send)] pub trait T {{ async fn g(&self); }}"
            ),
            true,
        ),
        (
            "async_trait by path on a trait",
            async_trait,
            format!(
                "{glob}#[async_trait::async_trait(?Send)] pub trait T {{ async fn g(&self); }}"
            ),
            true,
        ),
        (
            "async_trait through a local re-export",
            async_trait,
            format!("{glob}use store::async_trait; #[async_trait] pub trait T {{}}"),
            false,
        ),
        (
            "async_trait through axum's re-export",
            "async-trait = '0.1'\naxum = '0.7'\n",
            format!("{glob}use axum::async_trait; #[async_trait] pub trait T {{}}"),
            false,
        ),
        (
            "async_trait not imported",
            async_trait,
            format!("{glob}#[async_trait] pub trait T {{}}"),
            false,
        ),
        (
            "async_trait without the dependency",
            "",
            format!("{glob}use async_trait::async_trait; #[async_trait] pub trait T {{}}"),
            false,
        ),
        (
            "async_trait by path without the dependency",
            "",
            format!("{glob}#[async_trait::async_trait] pub trait T {{}}"),
            false,
        ),
        (
            "async_trait over an item spelling __self",
            async_trait,
            format!(
                "{glob}use async_trait::async_trait; #[async_trait] pub trait T {{ async fn g(&self) {{ __self(); }} }}"
            ),
            false,
        ),
        (
            "async_trait on an inherent impl",
            async_trait,
            format!("{glob}use async_trait::async_trait; struct S; #[async_trait] impl S {{}}"),
            false,
        ),
    ];
    for (why, dependencies, source, maps) in cases {
        let input = with_cargo_manifest(
            snapshot(&[("src/lib.rs", source), ("src/store.rs", "pub fn run() {}")]),
            &format!("{EDITION_2021}[dependencies]\n{dependencies}"),
        );
        let data = project_rust_source(&input, 20);
        // The glob's own site: `use store as tokio` leads to the file too (#1959).
        let mut sites = data["production"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pair| pair["target"]["path"] == "src/store.rs")
            .flat_map(|pair| pair["sites"].as_array().unwrap());
        let called = sites.any(|site| site["spelling"] == "store::*");
        assert_eq!(called, *maps, "{why}: {data}");
    }
}

/// An `extern crate .. as tokio;` in the crate root takes `tokio` in the extern prelude, so
/// `#[tokio::test]` in a child module is not proved to be tokio's. A leading `::` in edition
/// 2015 reads `tokio` from the crate root, where an import can bind it.
#[test]
fn references_rust_known_attribute_macro_crate_root_bindings_of_tokio() {
    let child = "use crate::store::*; fn f() { run(); } #[tokio::test] async fn t() {}";
    let global = "use crate::store::*; fn f() { run(); } #[::tokio::test] async fn t() {}";
    let edition_2015 = PACKAGE;
    for (why, edition, root, child, maps) in [
        ("plain", EDITION_2021, "mod store; mod child;", child, true),
        (
            "extern crate alias",
            EDITION_2021,
            "extern crate other as tokio; mod store; mod child;",
            child,
            false,
        ),
        (
            "own extern crate",
            EDITION_2021,
            "extern crate tokio; mod store; mod child;",
            child,
            true,
        ),
        (
            "2015 root import, no ::",
            edition_2015,
            "use store as tokio; mod store; mod child;",
            child,
            true,
        ),
        (
            "2015 root import, ::",
            edition_2015,
            "use store as tokio; mod store; mod child;",
            global,
            false,
        ),
        (
            "2021 root import, ::",
            EDITION_2021,
            "use store as tokio; mod store; mod child;",
            global,
            true,
        ),
    ] {
        let input = with_cargo_manifest(
            snapshot(&[
                ("src/lib.rs", root),
                ("src/store.rs", "pub fn run() {}"),
                ("src/child.rs", child),
            ]),
            &format!("{edition}[dependencies]\ntokio = '1'\nother = '1'\n"),
        );
        let data = references::project(&input, &["src/child.rs".into()], 20, &mut || Ok(()))
            .unwrap()
            .data;
        assert_eq!(
            has_edge(&data, "src/child.rs", "src/store.rs"),
            maps,
            "{why}: {data}"
        );
    }
}

/// A failed proof makes its scope opaque, which can fail a proof already checked: here
/// `#[tokio::main]` in `a` reads `tokio` past a glob over `b`, and `b` turns opaque when its
/// own `#[async_trait::async_trait]` is not proved. `a`'s proof is checked first, so only
/// the recheck fails it; `d` reaches `run` through globs over `a` and `store`, which an
/// opaque `a` leaves unknown (`b`'s glob is private, so `a` does not export it).
#[test]
fn references_rust_known_attribute_macro_proofs_are_rechecked_after_a_failure() {
    for (dependencies, maps) in [
        ("tokio = '1'\nasync-trait = '0.1'\n", true),
        ("tokio = '1'\n", false),
    ] {
        let input = with_cargo_manifest(
            snapshot(&[
                ("src/lib.rs", "mod a; mod b; mod d; mod store;"),
                (
                    "src/a.rs",
                    "pub use crate::store::*; use crate::b::*; #[tokio::main] async fn main() {}",
                ),
                ("src/b.rs", "#[async_trait::async_trait] pub trait T {}"),
                ("src/d.rs", "use crate::a::*; fn f() { run(); }"),
                ("src/store.rs", "pub fn run() {}"),
            ]),
            &format!("{EDITION_2021}[dependencies]\n{dependencies}"),
        );
        let data = references::project(&input, &["src/d.rs".into()], 20, &mut || Ok(()))
            .unwrap()
            .data;
        assert_eq!(
            has_edge(&data, "src/d.rs", "src/store.rs"),
            maps,
            "{dependencies}: {data}"
        );
    }
}

/// A glob over another dependency could export a module named `tokio` or `async_trait`,
/// which shadows the extern prelude, so the attribute could be another crate's macro.
/// Ordinary external attribution waives such a glob; the known-macro proof does not, and
/// the attribute's scope stays opaque. `d` reaches `run` through globs over `a` and
/// `store`, which an opaque `a` leaves unknown (`other`'s glob is private to `a`).
#[test]
fn references_rust_known_attribute_macro_behind_an_external_glob_is_not_proved() {
    for (why, source, maps) in [
        (
            "tokio, no external glob",
            "pub use crate::store::*; #[tokio::main] async fn main() {}",
            true,
        ),
        (
            "tokio behind an external glob",
            "pub use crate::store::*; use other::*; #[tokio::main] async fn main() {}",
            false,
        ),
        (
            "async_trait by path, no external glob",
            "pub use crate::store::*; #[async_trait::async_trait] pub trait T {}",
            true,
        ),
        (
            "async_trait by path behind an external glob",
            "pub use crate::store::*; use other::*; #[async_trait::async_trait] pub trait T {}",
            false,
        ),
    ] {
        let input = with_cargo_manifest(
            snapshot(&[
                ("src/lib.rs", "mod a; mod d; mod store;"),
                ("src/a.rs", source),
                ("src/d.rs", "use crate::a::*; fn f() { run(); }"),
                ("src/store.rs", "pub fn run() {}"),
            ]),
            &format!(
                "{EDITION_2021}[dependencies]\ntokio = '1'\nasync-trait = '0.1'\nother = '1'\n"
            ),
        );
        let data = references::project(&input, &["src/d.rs".into()], 20, &mut || Ok(()))
            .unwrap()
            .data;
        assert_eq!(
            has_edge(&data, "src/d.rs", "src/store.rs"),
            maps,
            "{why}: {data}"
        );
    }
}
