//! #1674: completeness per answer, over a real native publication with fresh bindings.
//! Rust token trees of macros outside the allowlist are opaque gaps, so most fixture
//! documents are `partial` the way 693 of this repository's 740 Rust documents are.
use super::*;
use crate::store::mcp_read::explore_semantic_tests::{PRODUCER, PublishedFixture};

/// The standalone incoming tool's read and projection of `Target` in `defs/target.rs`.
fn incoming_page(
    fixture: &PublishedFixture,
    root: (&str, &str),
    limit: usize,
    compact: bool,
) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(root.0, root.1);
    let found = read
        .mcp_incoming_excluding_bound_elsewhere(
            &root.syntax_id,
            limit,
            Some(fixture.pin),
            Some(PRODUCER),
            false,
            &mut || Ok(()),
        )
        .unwrap()
        .unwrap();
    let semantic = read
        .mcp_call_semantics(
            Some(PRODUCER),
            &root.document,
            found.calls.iter().map(|call| &call.call),
        )
        .unwrap();
    let page = incoming(
        &json!(1),
        found,
        &semantic,
        &Default::default(),
        compact,
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap();
    super::size_tests::assert_catalog_valid("trellis_incoming_calls", &[&page]);
    page
}

fn outgoing_page(fixture: &PublishedFixture, path: &str, name: &str, compact: bool) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(path, name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let found = read
        .mcp_outgoing_with_lines_excluding(
            &root.syntax_id,
            50,
            None,
            Some(fixture.pin),
            &std::time::Instant::now,
            deadline,
        )
        .unwrap()
        .unwrap();
    let semantic = read
        .mcp_call_semantics(
            Some(PRODUCER),
            &root.document,
            found.calls.iter().map(|call| &call.selected.call),
        )
        .unwrap();
    let page = outgoing(
        &json!(1),
        found,
        &semantic,
        &Default::default(),
        compact,
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap();
    super::size_tests::assert_catalog_valid("trellis_outgoing_calls", &[&page]);
    page
}

fn codes(page: &Value) -> Vec<&str> {
    page["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| warning["code"].as_str().unwrap())
        .collect()
}

/// The 2026-12-13 trace: every name match is measured and bound, while the callers' own
/// documents and an unrelated one are `partial` from opaque macros that never mention the
/// name, and an unrelated document is parse-recovered. The answer is complete.
#[test]
fn bound_callers_are_complete_beside_unrelated_partial_documents() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); quiet!(1, other(2)); }\n"),
            (
                "src/b.rs",
                "fn B() {\n    Target();\n    #[allow(unused)]\n    let x = 1;\n}\n",
            ),
            ("src/noise.rs", "fn N() { other!(x, y()); }\n"),
            ("src/broken.rs", "fn Q() { other(); }\nfn R( {\n"),
        ],
        &[
            ("src/a.rs", "defs/target.rs"),
            ("src/b.rs", "defs/target.rs"),
        ],
    );
    for compact in [false, true] {
        let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50, compact);
        let rust = page["data"]["scopeCoverage"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["language"] == "rust")
            .unwrap();
        assert!(rust["coverage"]["partial"].as_u64().unwrap() >= 3, "{page}");
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "complete", "{page}");
        assert_eq!(completeness["boundSites"], 2, "{page}");
        assert_eq!(completeness["unprovenSites"], 0, "{page}");
        assert_eq!(completeness["gapDocuments"], 0, "{page}");
        assert_eq!(completeness["gaps"], json!([]), "{page}");
        assert_eq!(completeness["truncated"], false, "{page}");
        assert_eq!(
            completeness["limits"],
            json!([
                "aliases",
                "functionValues",
                "reExports",
                "dynamicDispatch",
                "implicitCalls",
                "procMacros"
            ])
        );
        assert!(
            completeness["note"]
                .as_str()
                .unwrap()
                .starts_with("All 2 name-matched")
        );
        assert_eq!(page["partial"], false, "{page}");
        assert!(!codes(&page).contains(&"coverageIncomplete"), "{page}");
        assert!(serde_json::to_vec(completeness).unwrap().len() < 512);
    }
}

/// A macro token tree that spells the name could hide a call: the answer is partial, names
/// the place, and warns `coverageIncomplete` for it alone.
#[test]
fn a_macro_gap_spelling_the_name_makes_the_answer_partial() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            (
                "src/hidden.rs",
                "fn H() {\n    let _ = 1;\n    wrap!(Target());\n}\n",
            ),
            (
                "src/prefix.rs",
                "fn P() { wrap!(TargetLike(), my_Target()); }\n",
            ),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50, false);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{page}");
    assert_eq!(completeness["boundSites"], 1, "{page}");
    assert_eq!(completeness["unprovenSites"], 0, "{page}");
    assert_eq!(completeness["gapDocuments"], 1, "{page}");
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/hidden.rs","line":3}]),
        "{page}"
    );
    assert_eq!(page["partial"], true, "{page}");
    assert_eq!(page["truncated"], false, "{page}");
    assert_eq!(page["warnings"][0]["code"], "coverageIncomplete", "{page}");
    assert!(
        page["warnings"][0]["message"]
            .as_str()
            .unwrap()
            .ends_with("first at src/hidden.rs:3"),
        "{page}"
    );
}

/// A parse-recovered document may leave any source unmeasured, so one that spells the name
/// anywhere counts, even beside its own measured call.
#[test]
fn a_parse_recovered_document_that_spells_the_name_makes_it_partial() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("src/broken.rs", "fn B() { Target(); }\nfn C( {\n"),
        ],
        &[
            ("src/a.rs", "defs/target.rs"),
            ("src/broken.rs", "defs/target.rs"),
        ],
    );
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50, false);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{page}");
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/broken.rs","line":1}]),
        "{page}"
    );
    assert_eq!(page["partial"], true, "{page}");
}

/// JavaScript decodes `\u` escapes in identifiers, so a parse-recovered document holding a
/// backslash could spell the name; one with neither the name nor an escape cannot. There is
/// no JavaScript producer, so the escaped caller itself is unproven too.
#[test]
fn a_javascript_unicode_escape_could_spell_the_name() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("defs/target.js", "function Target() {}\n"),
        (
            "src/escaped.js",
            "function E() { \\u0054arget(); }\nfunction (\n",
        ),
        ("src/plain.js", "function F() { other(); }\nfunction (\n"),
    ] {
        let path = workspace.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let store = crate::store::Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
        &store,
        &crate::indexer::IndexOptions::new(workspace.path().to_owned()),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let read = store.evidence_response().unwrap();
    let found = read
        .mcp_find_with_lines_in("Target", 20, Some(pin), None)
        .unwrap();
    let root = found
        .symbols
        .iter()
        .map(|symbol| &symbol.symbol.declaration)
        .find(|declaration| declaration.document.path == "defs/target.js")
        .unwrap()
        .clone();
    let found = read
        .mcp_incoming_excluding_bound_elsewhere(
            &root.syntax_id,
            50,
            Some(pin),
            None,
            false,
            &mut || Ok(()),
        )
        .unwrap()
        .unwrap();
    let semantic = read
        .mcp_call_semantics(
            None,
            &root.document,
            found.calls.iter().map(|call| &call.call),
        )
        .unwrap();
    let page = incoming(
        &json!(1),
        found,
        &semantic,
        &Default::default(),
        false,
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap();
    super::size_tests::assert_catalog_valid("trellis_incoming_calls", &[&page]);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["gapDocuments"], 1, "{page}");
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/escaped.js","line":1}]),
        "{page}"
    );
    assert_eq!(completeness["status"], "partial", "{page}");
    assert_eq!(page["partial"], true, "{page}");
}

/// A page that holds less than the relation is partial, says so, and says how to continue;
/// unproven callers count too.
#[test]
fn a_cut_or_unproven_answer_is_partial_with_the_reason() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("src/b.rs", "fn B() { Target(); }\n"),
            ("src/c.rs", "fn C() { Target(); }\n"),
        ],
        &[
            ("src/a.rs", "defs/target.rs"),
            ("src/b.rs", "defs/target.rs"),
        ],
    );
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 1, false);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{page}");
    assert_eq!(completeness["truncated"], true, "{page}");
    assert_eq!(completeness["boundSites"], 1, "{page}");
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .starts_with("More sites past the limit: raise `limit`"),
        "{page}"
    );
    assert_eq!(page["partial"], true, "{page}");
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50, false);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["truncated"], false, "{page}");
    assert_eq!(completeness["boundSites"], 2, "{page}");
    assert_eq!(completeness["unprovenSites"], 1, "{page}");
    assert_eq!(completeness["status"], "partial", "{page}");
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .starts_with("1 unproven site"),
        "{page}"
    );
}

/// Outgoing calls probe the owner's own range: an opaque token tree with a `(` could hold a
/// call, and one without cannot.
#[test]
fn an_opaque_gap_with_a_call_shape_in_the_body_makes_outgoing_partial() {
    let fixture = PublishedFixture::new(
        &[(
            "src/o.rs",
            "fn Target() {}\nfn O() {\n    Target();\n    wrap!(hidden());\n}\nfn P() {\n    Target();\n    quiet![1, 2];\n}\nfn Q() { wrap!(elsewhere()); }\n",
        )],
        &[("src/o.rs", "src/o.rs")],
    );
    for compact in [false, true] {
        let page = outgoing_page(&fixture, "src/o.rs", "O", compact);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{page}");
        assert_eq!(completeness["boundSites"], 1, "{page}");
        assert_eq!(
            completeness["gaps"],
            json!([{"path":"src/o.rs","line":4}]),
            "{page}"
        );
        assert_eq!(
            completeness["limits"],
            json!(["dynamicDispatch", "implicitCalls", "procMacros"])
        );
        assert_eq!(page["partial"], true, "{page}");
        assert_eq!(page["warnings"][0]["code"], "coverageIncomplete", "{page}");
        let page = outgoing_page(&fixture, "src/o.rs", "P", compact);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "complete", "{page}");
        assert_eq!(completeness["boundSites"], 1, "{page}");
        assert_eq!(page["partial"], false, "{page}");
        assert!(!codes(&page).contains(&"coverageIncomplete"), "{page}");
    }
}
