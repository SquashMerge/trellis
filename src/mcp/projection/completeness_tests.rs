//! #1674: completeness per answer, over a real native publication with fresh bindings.
//! Rust token trees of macros outside the allowlist are opaque gaps, so most fixture
//! documents are `partial` the way 693 of this repository's 740 Rust documents are.
use super::*;
use crate::store::mcp_read::explore_semantic_tests::{PRODUCER, PublishedFixture};

/// #1793: settlement seals the fixture's zero-use Rust macro definition region, but a Rust
/// seal earns no reference credit, so the graph's reference coverage is the native one, and
/// its call completeness and references are unchanged.
#[test]
#[cfg(feature = "test-support")]
fn a_sealed_rust_zero_use_region_earns_no_reference_coverage() {
    use crate::graph_query::GraphDirection::Callers;
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

    let fixture = ReferenceFixture::split();
    let expr = fixture.endpoint("expr");
    let absent = fixture.endpoint("absent");
    let subjects = [&absent, &expr];
    let calls = json!({"gapDocuments":1,"status":"partial","boundSites":0,"unprovenSites":0});
    for (pin, uncovered) in [(fixture.native_pin, 1), (fixture.pin, 1)] {
        let relation = fixture.relation(pin, Callers, &subjects, &Default::default());
        let page = with_references(
            "trellis_call_graph",
            json!({"requestId":1,"truncated":false,"data":{"result":{"edges":[]},"completeness":calls}}),
            true,
            &relation,
            Some(&subjects),
        )
        .unwrap();
        assert_eq!(
            page["data"]["referenceCoverage"],
            json!({"gapDocuments":uncovered})
        );
        assert_eq!(page["data"]["completeness"], calls);
        assert_eq!(
            page["data"]["references"],
            json!({"total":0,"omitted":0,"items":[],"provenance":[]})
        );
    }
}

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
            0,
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
    let places = first_places(&found.unmeasured);
    let mut page = incoming(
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
    // #1795: `gaps` now samples only the blocking documents without a candidate row. These
    // #1674, #1738 and #1788 regressions check which documents could hold a site, and where
    // first, so they read each gap document's first place (#1674's sample) instead; the
    // #1795 tests read the summary as emitted (`textual_page_at`).
    page["data"]["completeness"]["gaps"] = places;
    page
}

/// The first three gap documents' first places, as #1674 sampled them.
fn first_places(unmeasured: &crate::store::unmeasured::Unmeasured) -> Value {
    unmeasured
        .samples
        .iter()
        .map(|place| json!({"path":place.path,"line":place.line}))
        .collect()
}

fn outgoing_page(fixture: &PublishedFixture, path: &str, name: &str, compact: bool) -> Value {
    outgoing_page_with(fixture, path, name, compact, false)
}

/// `omit_external` leaves out the external calls, as `includeExternal:false` does (#665).
fn outgoing_page_with(
    fixture: &PublishedFixture,
    path: &str,
    name: &str,
    compact: bool,
    omit_external: bool,
) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(path, name);
    let deadline = std::time::Instant::now() + crate::testing::HANG_BACKSTOP;
    let found = read
        .mcp_outgoing_with_lines_excluding(
            &root.syntax_id,
            0,
            50,
            omit_external.then_some(Some(PRODUCER)),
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
            // #1795: an incoming warning names no path or name; the place is a candidate.
            .ends_with("could hold a site of this answer (name 1); see completeness.gaps and gapCandidates."),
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
        (
            "src/nbsp.js",
            "function N() {\n  return\u{a0}Target();\n}\nfunction (\n",
        ),
        ("src/plain.js", "function F() { other(); }\nfunction (\n"),
    ] {
        let path = workspace.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let store = crate::testing::retry_admission(|| {
        crate::store::Store::open_for_tests(state.path(), workspace.path())
    });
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
            0,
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
    // A call after U+00A0, a JavaScript separator, counts too.
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["gapDocuments"], 2, "{page}");
    // #1795: a whole-document spelling is a `name` candidate.
    let places: Vec<_> = completeness["gapCandidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"path":row["path"],"line":row["line"]}))
        .collect();
    assert_eq!(
        json!(places),
        json!([{"path":"src/escaped.js","line":1},{"path":"src/nbsp.js","line":2}]),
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
    // #1795: the whole relation, listed, with no gap: `textual`, not `complete`.
    assert_eq!(completeness["status"], "textual", "{page}");
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .starts_with("1 unproven site"),
        "{page}"
    );
}

/// Outgoing calls probe the owner's own range: an opaque token tree with a `(` could hold a
/// call, and a known macro's without one cannot (#1738: a user macro's always could).
#[test]
fn an_opaque_gap_with_a_call_shape_in_the_body_makes_outgoing_partial() {
    let fixture = PublishedFixture::new(
        &[(
            "src/o.rs",
            "fn Target() {}\nfn O() {\n    Target();\n    let _ = wrap!(hidden());\n}\nfn P() {\n    Target();\n    json![1, 2];\n}\nfn Q() { let _ = wrap!(elsewhere()); }\n",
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
            json!([
                "functionValues",
                "dynamicDispatch",
                "implicitCalls",
                "procMacros"
            ])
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

/// A call graph's answer, with the reader's unmeasured probe of its expanded nodes.
fn graph_page(fixture: &PublishedFixture, root: (&str, &str), callers: bool) -> Value {
    graph_page_in(fixture, root, callers, None)
}

fn graph_page_in(
    fixture: &PublishedFixture,
    root: (&str, &str),
    callers: bool,
    app: Option<&[&str]>,
) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(root.0, root.1);
    let mut arguments = json!({"schemaVersion":1,"symbolId":root.syntax_id,
        "semanticProducerId":PRODUCER});
    let direction = if callers {
        arguments["direction"] = json!("callers");
        crate::graph_query::GraphDirection::Callers
    } else {
        crate::graph_query::GraphDirection::Callees
    };
    let mut query = crate::mcp::tools::call_graph_query(&arguments);
    query.app_paths =
        app.map(|files| std::sync::Arc::new(files.iter().map(|file| (*file).to_owned()).collect()));
    // The unscoped answer the MCP read projects (#1687).
    let lean = direction == crate::graph_query::GraphDirection::Callers;
    let mut answer = read
        .graph_query_reading(&query, direction, Some(fixture.pin), &mut || Ok(()), lean)
        .unwrap();
    let unmeasured = match &answer.outcome {
        Ok(result) => read
            .mcp_graph_unmeasured(result, answer.basis, &mut || Ok(()))
            .unwrap(),
        Err(error) => panic!("graph failed: {error:?}"),
    };
    let page = call_graph(
        &json!(1),
        &mut answer,
        &unmeasured,
        None,
        &Default::default(),
        &Default::default(),
        false,
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap();
    super::size_tests::assert_catalog_valid("trellis_call_graph", &[&page]);
    assert_agrees(&page);
    page
}

/// #1687: the contract-v1 `GraphResult` and the envelope agree by construction: the envelope
/// repeats the result's `partial` and `warnings`, which follow the answer's completeness.
fn assert_agrees(page: &Value) {
    let result = &page["data"]["result"];
    assert_eq!(result["partial"], page["partial"], "{page}");
    assert_eq!(result["warnings"], page["warnings"], "{page}");
    let historical = result["semanticProjections"]
        .as_array()
        .is_some_and(|projections| !projections.is_empty());
    assert_eq!(
        page["partial"].as_bool().unwrap(),
        page["data"]["completeness"]["status"] == "partial" || historical,
        "{page}"
    );
    assert_eq!(
        page["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == "coverageIncomplete"),
        page["data"]["completeness"]["gapDocuments"] != 0,
        "{page}"
    );
}

/// #1687: `GraphResult.partial` and its `coverageIncomplete` are scoped to the answer's sites.
/// The documents here have selected `partial` native tuples from opaque macros, returned in
/// `result.coverage`, yet no gap could hold a site of an expanded node and every site is
/// bound: the result is not partial. A gap that spells an expanded name, an unproven site or
/// a graph bound (`maxNodes`) each makes it partial.
#[test]
fn graph_result_partial_follows_the_answers_sites() {
    let quiet = "fn H() { wrap!(other()); }\n";
    let calm = "fn U() {}\n";
    let cases = [
        // (hidden, u, extra, partial, gap)
        (quiet, calm, json!({}), false, false),
        ("fn H() { wrap!(Target()); }\n", calm, json!({}), true, true),
        (quiet, "fn U() { Target(); }\n", json!({}), true, false),
        (quiet, calm, json!({"maxNodes":2}), true, false),
    ];
    for (hidden, u, extra, partial, gap) in cases {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() { quiet![1]; }\n"),
                ("src/a.rs", "fn A() { Target(); quiet!(1, other(2)); }\n"),
                ("src/c.rs", "fn C() { Target(); }\n"),
                ("src/noise.rs", "fn N() { other!(x, y()); }\n"),
                ("src/hidden.rs", hidden),
                ("src/u.rs", u),
            ],
            &[
                ("src/a.rs", "defs/target.rs"),
                ("src/c.rs", "defs/target.rs"),
            ],
        );
        let mut arguments = json!({"direction":"callers"});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        let run = graph_run(&fixture, ("defs/target.rs", "Target"), arguments, None);
        let result = run.answer.outcome.as_ref().unwrap();
        assert!(
            result
                .coverage
                .iter()
                .any(|row| row.selected
                    && row.state == crate::semantic_evidence::CoverageState::Partial),
            "{}",
            run.full
        );
        for page in [&run.full, &run.compact] {
            let labels = &page["data"]["result"];
            assert_eq!(labels["partial"], partial, "{hidden} {u} {extra}: {page}");
            assert_eq!(
                labels["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|warning| warning["code"] == "coverageIncomplete"),
                gap,
                "{page}"
            );
        }
    }
}

/// Caller graphs probe each expanded node's searched scope for its name: a macro gap that
/// spells the root's name makes the graph partial and is listed; one that only spells a
/// longer name does not.
#[test]
fn a_caller_graph_lists_a_macro_gap_spelling_an_expanded_name() {
    for (hidden, gaps) in [
        (
            "fn H() {\n    wrap!(Target());\n}\n",
            json!([{"path":"src/hidden.rs","line":2}]),
        ),
        ("fn H() {\n    wrap!(TargetLike());\n}\n", json!([])),
    ] {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a.rs", "fn A() { Target(); }\n"),
                ("src/hidden.rs", hidden),
            ],
            &[("src/a.rs", "defs/target.rs")],
        );
        let page = graph_page(&fixture, ("defs/target.rs", "Target"), true);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{page}");
        assert_eq!(completeness["boundSites"], 1, "{page}");
        assert_eq!(completeness["unprovenSites"], 0, "{page}");
        let partial = gaps != json!([]);
        assert_eq!(completeness["gapDocuments"], u64::from(partial), "{page}");
        assert_eq!(
            completeness["status"],
            if partial { "partial" } else { "complete" },
            "{page}"
        );
        assert_eq!(page["partial"], partial, "{page}");
        assert_eq!(
            page["warnings"][0]["code"] == "coverageIncomplete",
            partial,
            "{page}"
        );
    }
}

/// Callee graphs probe each expanded node's own range: an opaque token tree with a `(` in
/// the root's body makes the graph partial and is listed; a known macro's without one cannot
/// hold a call.
#[test]
fn a_callee_graph_lists_an_opaque_gap_with_a_call_shape_in_an_expanded_body() {
    let fixture = PublishedFixture::new(
        &[(
            "src/o.rs",
            "fn Target() {}\nfn O() {\n    Target();\n    let _ = wrap!(hidden());\n}\nfn P() {\n    Target();\n    json![1, 2];\n}\n",
        )],
        &[("src/o.rs", "src/o.rs")],
    );
    for (root, gaps) in [
        ("O", json!([{"path":"src/o.rs","line":4}])),
        ("P", json!([])),
    ] {
        let page = graph_page(&fixture, ("src/o.rs", root), false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{root} {page}");
        assert_eq!(completeness["boundSites"], 1, "{root} {page}");
        let partial = gaps != json!([]);
        assert_eq!(
            completeness["status"],
            if partial { "partial" } else { "complete" },
            "{root} {page}"
        );
        assert_eq!(page["partial"], partial, "{root} {page}");
        assert_eq!(
            completeness["limits"],
            json!([
                "functionValues",
                "dynamicDispatch",
                "implicitCalls",
                "procMacros"
            ])
        );
    }
}

/// Rust compares names after NFC, which maps the Kelvin sign to `K`: a macro gap spelling
/// `K` with it could hide a call of `K`. A gap with only longer ASCII names cannot.
#[test]
fn a_kelvin_sign_in_a_macro_gap_could_spell_a_rust_name() {
    for (hidden, partial) in [
        ("fn H() {\n    wrap!(\u{212A}());\n}\n", true),
        ("fn H() {\n    wrap!(KK(), Kx());\n}\n", false),
    ] {
        let fixture = PublishedFixture::new(
            &[
                ("defs/k.rs", "fn K() {}\n"),
                ("src/a.rs", "fn A() { K(); }\n"),
                ("src/hidden.rs", hidden),
            ],
            // The fixture producer binds only `Target`, so `A`'s call stays unproven here; the
            // gap count is what this checks.
            &[],
        );
        let page = incoming_page(&fixture, ("defs/k.rs", "K"), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["unprovenSites"], 1, "{page}");
        assert_eq!(completeness["gapDocuments"], u64::from(partial), "{page}");
        assert_eq!(
            page["warnings"][0]["code"] == "coverageIncomplete",
            partial,
            "{page}"
        );
        if partial {
            assert_eq!(
                completeness["gaps"],
                json!([{"path":"src/hidden.rs","line":2}]),
                "{page}"
            );
        }
    }
}

/// A caller graph under an `app` filter admits only that app's callers, so only that app's
/// unmeasured source could hide one: a matching gap elsewhere leaves the answer complete.
#[test]
fn a_caller_graph_probes_only_the_app_it_answers_for() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("other/hidden.rs", "fn H() {\n    wrap!(Target());\n}\n"),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let app = ["defs/target.rs", "src/a.rs"];
    let page = graph_page_in(&fixture, ("defs/target.rs", "Target"), true, Some(&app));
    assert_eq!(page["data"]["completeness"]["status"], "complete", "{page}");
    assert_eq!(page["data"]["completeness"]["gapDocuments"], 0, "{page}");
    let app = ["defs/target.rs", "src/a.rs", "other/hidden.rs"];
    let page = graph_page_in(&fixture, ("defs/target.rs", "Target"), true, Some(&app));
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"other/hidden.rs","line":2}]),
        "{page}"
    );
}

/// The scope read checks the deadline as it goes: a deadline that passes after the first
/// check fails the read typed, with no answer, however few documents remain.
#[test]
fn the_unmeasured_scope_read_stops_at_the_deadline() {
    let fixture = PublishedFixture::new(
        &[
            ("src/a.rs", "fn A() { wrap!(Target()); }\n"),
            ("src/b.rs", "fn B() { wrap!(Target()); }\n"),
        ],
        &[],
    );
    let read = fixture.store.evidence_response().unwrap();
    let mut checks = 0;
    let mut check = || {
        checks += 1;
        if checks > 1 {
            anyhow::bail!("deadline_exceeded: test deadline");
        }
        Ok(())
    };
    let error = read
        .mcp_find_unmeasured("Target", None, &mut check)
        .unwrap_err();
    assert!(
        error.to_string().starts_with("deadline_exceeded"),
        "{error}"
    );
    let complete = read
        .mcp_find_unmeasured("Target", None, &mut || Ok(()))
        .unwrap();
    assert_eq!(complete.documents, 2);
}

/// A native-only publication of `files`, with sources over `max_file_bytes` (when given)
/// and `fifos` admitted unread by capture (#576).
fn native_store(
    files: &[(&str, &[u8])],
    max_file_bytes: Option<u64>,
    fifos: &[&str],
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    crate::store::Store,
    crate::model::IndexPin,
) {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    for (path, bytes) in files {
        let path = workspace.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    for path in fifos {
        let path = workspace.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    }
    let store = crate::testing::retry_admission(|| {
        crate::store::Store::open_for_tests(state.path(), workspace.path())
    });
    let mut options = crate::indexer::IndexOptions::new(workspace.path().to_owned());
    if let Some(max) = max_file_bytes {
        options.max_file_bytes = max;
    }
    let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
        &store,
        &options,
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    (state, workspace, store, pin)
}

/// The standalone incoming answer for the declaration `name` in `path`, without a producer.
fn native_incoming(
    store: &crate::store::Store,
    pin: crate::model::IndexPin,
    path: &str,
    name: &str,
) -> Value {
    let read = store.evidence_response().unwrap();
    let found = read
        .mcp_find_with_lines_in(name, 20, Some(pin), None)
        .unwrap();
    let root = found
        .symbols
        .iter()
        .map(|symbol| &symbol.symbol.declaration)
        .find(|declaration| declaration.document.path == path)
        .unwrap()
        .clone();
    let found = read
        .mcp_incoming_excluding_bound_elsewhere(
            &root.syntax_id,
            0,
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
    let places = first_places(&found.unmeasured);
    let mut page = incoming(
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
    page["data"]["completeness"]["gaps"] = places;
    page
}

/// An escaped call to a non-ASCII JavaScript name is all ASCII, yet it calls the name: a
/// parse-recovered document holding one counts; a plain broken one does not.
#[test]
fn an_escaped_call_to_a_non_ascii_javascript_name_counts() {
    let (_state, _workspace, store, pin) = native_store(
        &[
            ("defs/e.js", "function \u{e9}() {}\n".as_bytes()),
            (
                "src/escaped.js",
                b"function E() { \\u00E9(); }\nfunction (\n",
            ),
            ("src/plain.js", b"function F() { other(); }\nfunction (\n"),
        ],
        None,
        &[],
    );
    let page = native_incoming(&store, pin, "defs/e.js", "\u{e9}");
    let completeness = &page["data"]["completeness"];
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/escaped.js","line":1}]),
        "{page}"
    );
    assert_eq!(completeness["gapDocuments"], 1, "{page}");
}

/// Capture admits oversized, non-UTF-8 and non-regular sources without their text (#576):
/// any of them could hold a call, so each is a gap at line 1, for incoming calls and find.
#[test]
fn unread_sources_could_hold_any_site() {
    let (_state, _workspace, store, pin) = native_store(
        &[
            ("defs/target.rs", b"fn Target() {}\n"),
            ("src/a.rs", b"fn A() { Target(); }\n"),
            ("src/big.rs", &[b'/'; 200]),
            ("src/bad.rs", &[0xff, 0xfe, b'\n']),
        ],
        Some(100),
        &["src/pipe.rs"],
    );
    let page = native_incoming(&store, pin, "defs/target.rs", "Target");
    let completeness = &page["data"]["completeness"];
    assert_eq!(
        completeness["gaps"],
        json!([
            {"path":"src/bad.rs","line":1},
            {"path":"src/big.rs","line":1},
            {"path":"src/pipe.rs","line":1}
        ]),
        "{page}"
    );
    assert_eq!(completeness["gapDocuments"], 3, "{page}");
    assert_eq!(page["partial"], true, "{page}");
    let read = store.evidence_response().unwrap();
    let found = read
        .mcp_find_unmeasured("Target", None, &mut || Ok(()))
        .unwrap();
    assert_eq!(found.documents, 3);
}

/// Find also matches literal substrings of syntax IDs, which a declaration hidden in a gap
/// would have but no source spells: an ID-shaped query counts every unmeasured region.
#[test]
fn an_id_shaped_find_query_counts_every_unmeasured_region() {
    let fixture = PublishedFixture::new(&[("src/a.rs", "fn A() { quiet!(1); }\n")], &[]);
    let read = fixture.store.evidence_response().unwrap();
    for (query, documents) in [("sid:v1:", 1), ("v1:0a", 1), ("nothing_here", 0)] {
        let found = read
            .mcp_find_unmeasured(query, None, &mut || Ok(()))
            .unwrap();
        assert_eq!(found.documents, documents, "{query}");
    }
}

/// An external call left out by `includeExternal:false` (#665) still counts unless its fresh
/// binding proves the target: a possibly stale external binding makes the answer partial
/// whether it is listed or left out, and a fresh one leaves it complete either way.
#[test]
fn a_left_out_external_call_counts_unless_its_binding_proves_it() {
    let mut fixture = PublishedFixture::new(
        &[("src/o.rs", "fn O() { ext(); }\n")],
        &[("src/o.rs", "external:pkg ext")],
    );
    for (stale, status) in [(false, "complete"), (true, "partial")] {
        if stale {
            // An unrelated native publication: the external binding becomes possibly stale.
            fixture.advance_native();
        }
        for omit in [false, true] {
            let page = outgoing_page_with(&fixture, "src/o.rs", "O", omit, omit);
            let completeness = &page["data"]["completeness"];
            assert_eq!(
                completeness["status"], status,
                "stale {stale} omit {omit} {page}"
            );
            assert_eq!(page["partial"], stale, "stale {stale} omit {omit} {page}");
            assert_eq!(
                completeness["unprovenSites"],
                u64::from(stale),
                "stale {stale} omit {omit} {page}"
            );
            if omit {
                assert_eq!(page["data"]["externalOmitted"], 1, "{page}");
                assert_eq!(page["data"]["calls"], json!([]), "{page}");
            } else {
                assert_eq!(page["data"]["calls"].as_array().unwrap().len(), 1, "{page}");
                assert_eq!(completeness["boundSites"], u64::from(!stale), "{page}");
            }
        }
    }
}

/// #1701: a call graph's answer from `arguments` over `root`, read lean or whole, with the
/// reader's unmeasured probe, its stable node keys and both projections, and the semantic
/// tuple reads it made.
struct GraphRun {
    answer: crate::graph_query::GraphAnswer,
    full: Value,
    compact: Value,
    reads: std::collections::BTreeMap<crate::graph_read::SemanticRead, usize>,
}

fn graph_run(
    fixture: &PublishedFixture,
    root: (&str, &str),
    extra: Value,
    lean: Option<bool>,
) -> GraphRun {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(root.0, root.1);
    let mut arguments = json!({"schemaVersion":1,"symbolId":root.syntax_id,
        "semanticProducerId":PRODUCER});
    for (key, value) in extra.as_object().unwrap() {
        arguments[key] = value.clone();
    }
    let direction = if arguments["direction"] == "callers" {
        crate::graph_query::GraphDirection::Callers
    } else {
        crate::graph_query::GraphDirection::Callees
    };
    let query = crate::mcp::tools::call_graph_query(&arguments);
    crate::graph_read::take_semantic_reads();
    // The unscoped answer the MCP read projects (#1687), lean for callers by default.
    let lean = lean.unwrap_or(direction == crate::graph_query::GraphDirection::Callers);
    let mut answer = read
        .graph_query_reading(&query, direction, Some(fixture.pin), &mut || Ok(()), lean)
        .unwrap();
    let reads = crate::graph_read::take_semantic_reads();
    let result = answer.outcome.as_ref().unwrap();
    let unmeasured = read
        .mcp_graph_unmeasured(result, answer.basis, &mut || Ok(()))
        .unwrap();
    let keys = read
        .mcp_stable_lookup_keys(
            result.nodes.iter().map(|node| &node.declaration),
            answer.basis,
        )
        .unwrap();
    let mut page = |compact: bool| {
        let page = call_graph(
            &json!(1),
            &mut answer,
            &unmeasured,
            None,
            &keys,
            &Default::default(),
            compact,
            std::path::Path::new("/workspace"),
            false,
            true,
        )
        .unwrap()
        .unwrap();
        super::size_tests::assert_catalog_valid("trellis_call_graph", &[&page]);
        assert_agrees(&page);
        page
    };
    let (full, compact) = (page(false), page(true));
    GraphRun {
        answer,
        full,
        compact,
        reads,
    }
}

/// #1701: a caller graph reads its documents lean: their coverage, each proven site's own
/// call evidence and each returned node's declaration-fact proofs, never a document's whole
/// semantic tuple. Its answer, its byte-fitted prefixes and both projections are exactly the
/// whole-document reading's. The read counts are the regression guard: one coverage read per
/// document, one call read per name-matched site and one declaration read per returned node.
#[test]
fn a_caller_graph_reads_documents_lean_with_identical_answers() {
    use crate::graph_read::SemanticRead::*;
    let fixture = PublishedFixture::new(
        &[
            (
                "defs/target.rs",
                "fn Target() {}\nfn Near() { Target(); }\n",
            ),
            (
                "src/a.rs",
                "fn A1() { Target(); Target(); }\nfn A2() { Target(); }\n",
            ),
            ("src/b.rs", "fn B() { A1(); A2(); Target(); }\n"),
            ("src/c.rs", "fn C() { Target(); A1(); }\n"),
            ("tests/t.rs", "#[test]\nfn t() { A2(); Target(); }\n"),
        ],
        &[
            ("defs/target.rs", "defs/target.rs"),
            ("src/a.rs", "defs/target.rs"),
            ("tests/t.rs", "defs/target.rs"),
        ],
    );
    for extra in [
        json!({"direction":"callers"}),
        json!({"direction":"callers","depth":1}),
        json!({"direction":"callers","depth":3,"includeTests":true}),
        json!({"direction":"callers","maxCalls":2}),
    ] {
        let whole = graph_run(
            &fixture,
            ("defs/target.rs", "Target"),
            extra.clone(),
            Some(false),
        );
        let lean = graph_run(&fixture, ("defs/target.rs", "Target"), extra.clone(), None);
        let (whole_result, lean_result) = (
            whole.answer.outcome.as_ref().unwrap(),
            lean.answer.outcome.as_ref().unwrap(),
        );
        assert_eq!(lean_result, whole_result, "{extra}");
        assert_eq!(lean.full, whole.full, "{extra}");
        assert_eq!(lean.compact, whole.compact, "{extra}");
        for edges in 0..whole_result.edges.len() {
            assert_eq!(
                lean.answer.prefix(edges).unwrap(),
                whole.answer.prefix(edges).unwrap(),
                "{extra} prefix {edges}"
            );
        }
        let documents = lean.answer.facts.documents.len();
        let nodes = lean_result.nodes.len();
        assert_eq!(lean.reads.get(&Whole), None, "{extra}: {:?}", lean.reads);
        assert_eq!(lean.reads.get(&Coverage), Some(&documents), "{extra}");
        assert_eq!(lean.reads.get(&Declaration), Some(&nodes), "{extra}");
        assert_eq!(
            lean.reads.get(&Call),
            whole.reads.get(&Call),
            "the sites' own reads are unchanged: {extra}"
        );
        assert_eq!(whole.reads.get(&Whole), Some(&documents), "{extra}");
    }
}

/// #1701: a caller graph's gap probe covers only the nodes it searched below the depth
/// bound. A caller at the bound has no searched relation, so a gap spelling its name lies
/// past the answer.
#[test]
fn a_caller_at_the_depth_bound_is_not_probed() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("src/hidden.rs", "fn H() {\n    wrap!(A());\n}\n"),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    for (depth, gaps) in [
        (1, json!([])),
        (2, json!([{"path":"src/hidden.rs","line":2}])),
    ] {
        let run = graph_run(
            &fixture,
            ("defs/target.rs", "Target"),
            json!({"direction":"callers","depth":depth}),
            None,
        );
        let completeness = &run.compact["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{depth}: {}", run.compact);
        assert_eq!(
            completeness["status"],
            if depth == 1 { "complete" } else { "partial" },
            "{depth}: {}",
            run.compact
        );
    }
}

/// #1701: completeness names the unproven sites by node and reason, largest first (ties in
/// node order) and at most five, with each node's stable lookup key.
#[test]
fn a_call_graph_names_its_unproven_sites_within_the_bound() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            (
                "src/a.rs",
                "fn A1() { Target(); }\nfn A2() { Target(); }\nfn A3() { Target(); }\nfn A4() { Target(); }\nfn A5() { Target(); }\nfn A6() { Target(); }\n",
            ),
            (
                "src/u.rs",
                "fn U() { A3(); A3(); A3(); A1(); A2(); A4(); A5(); A6(); A6(); Target(); }\n",
            ),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let run = graph_run(
        &fixture,
        ("defs/target.rs", "Target"),
        json!({"direction":"callers"}),
        None,
    );
    for page in [&run.full, &run.compact] {
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["unprovenSites"], 10, "{page}");
        let unproven = completeness["unproven"].as_array().unwrap();
        let named: Vec<_> = unproven
            .iter()
            .map(|group| {
                (
                    group["lookupKey"].as_str().unwrap(),
                    group["sites"].as_u64().unwrap(),
                )
            })
            .collect();
        // Ties take node order: the root, then the first two one-site callers admitted.
        let ties: Vec<_> = run
            .answer
            .outcome
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter_map(|node| node.declaration.name.as_deref())
            .filter(|name| ["A1", "A2", "A4", "A5"].contains(name))
            .take(2)
            .map(|name| (format!("src/a.rs::{name}"), 1))
            .collect();
        let mut expected = vec![
            ("src/a.rs::A3".to_owned(), 3),
            ("src/a.rs::A6".to_owned(), 2),
            ("defs/target.rs::Target".to_owned(), 1),
        ];
        expected.extend(ties);
        let named: Vec<_> = named
            .into_iter()
            .map(|(key, sites)| (key.to_owned(), sites))
            .collect();
        assert_eq!(named, expected, "{page}");
        assert!(
            unproven
                .iter()
                .all(|group| group["reason"] == unproven[0]["reason"])
        );
        assert_eq!(completeness["unexpanded"], json!([]), "{page}");
        assert_eq!(completeness["unexpandedNodes"], 0, "{page}");
    }
}

/// #1701 review: a returned caller node whose declaration facts name a missing proof row is a
/// typed corrupt read in both readings, never a short or empty proof set. Its only proof
/// dropped, or one of its two proofs missing beside a present one (a mixed set), fails the
/// same way. The caller's edge proof is intact, so only the node's own facts are dangling.
#[test]
fn a_dangling_declaration_proof_fails_typed_in_both_readings() {
    for mixed in [false, true] {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a.rs", "fn A() { Target(); }\n"),
            ],
            &[("src/a.rs", "defs/target.rs")],
        );
        let caller = fixture.declaration("src/a.rs", "A").syntax_id.clone();
        let root = fixture.declaration("defs/target.rs", "Target");
        let query = crate::mcp::tools::call_graph_query(&json!({"schemaVersion":1,
            "symbolId":root.syntax_id,"semanticProducerId":PRODUCER,"direction":"callers"}));
        // Intact, both readings return the same proofs. The read ends before the corruption.
        {
            let read = fixture.store.evidence_response().unwrap();
            let proofs = |lean: bool| {
                read.graph_query_reading(
                    &query,
                    crate::graph_query::GraphDirection::Callers,
                    Some(fixture.pin),
                    &mut || Ok(()),
                    lean,
                )
                .unwrap()
                .outcome
                .unwrap()
                .provenance
            };
            assert_eq!(proofs(true), proofs(false));
        }
        assert_eq!(fixture.dangle_declaration_proof(&caller, mixed), 1);
        let read = fixture.store.evidence_response().unwrap();
        for lean in [true, false] {
            let error = read
                .graph_query_reading(
                    &query,
                    crate::graph_query::GraphDirection::Callers,
                    Some(fixture.pin),
                    &mut || Ok(()),
                    lean,
                )
                .map(|answer| answer.outcome.map(|result| result.nodes.len()))
                .unwrap_err();
            let integrity = error
                .downcast_ref::<crate::store::SelectedIntegrity>()
                .unwrap_or_else(|| panic!("mixed {mixed} lean {lean}: untyped {error:#}"));
            assert_eq!(
                integrity.0, "incompatible_index: semantic fact without provenance",
                "mixed {mixed} lean {lean}"
            );
        }
    }
}

/// #1738: the issue's spurious gap samples. A format string, its captures, and string
/// literals and comments in an opaque token tree cannot hold a call, so documents that spell the name only there leave incoming calls and caller graphs
/// complete. A real call inside an opaque token tree still counts.
#[test]
fn names_in_literals_comments_and_format_strings_are_not_call_gaps() {
    let spurious = [
        (
            "src/format.rs",
            "fn F(Target: u8) {\n    assert_eq!(Target, 200, \"{Target}: prior selected source: {Target}\");\n    eprintln!(\"driver: build scripts: {Target}\");\n}\n",
        ),
        (
            "src/include.rs",
            "fn I() { let _ = include_str!(\"Target/extractor_inputs.rs\"); }\n",
        ),
        (
            "src/json.rs",
            "fn J() { let _ = json!({\"displayName\":\"Target\", \"call\": \"Target()\"}); }\n",
        ),
        (
            "src/comment.rs",
            "fn C() { wrap!(/* Target() */ 1, // Target()\n 2); }\n",
        ),
    ];
    for (hidden, gaps) in [
        (None, json!([])),
        (
            Some("fn H() {\n    wrap!(vec![Target()]);\n}\n"),
            json!([{"path":"src/hidden.rs","line":2}]),
        ),
        (
            Some("fn H() {\n    wrap!(\"x\", assert_eq!(Target(), 1));\n}\n"),
            json!([{"path":"src/hidden.rs","line":2}]),
        ),
    ] {
        let mut sources = vec![
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
        ];
        sources.extend(spurious);
        sources.extend(hidden.map(|text| ("src/hidden.rs", text)));
        let fixture = PublishedFixture::new(&sources, &[("src/a.rs", "defs/target.rs")]);
        let partial = gaps != json!([]);
        for page in [
            incoming_page(&fixture, ("defs/target.rs", "Target"), 50, false),
            graph_page(&fixture, ("defs/target.rs", "Target"), true),
        ] {
            let completeness = &page["data"]["completeness"];
            assert_eq!(completeness["gaps"], gaps, "{page}");
            assert_eq!(completeness["gapDocuments"], u64::from(partial), "{page}");
            assert_eq!(completeness["boundSites"], 1, "{page}");
            assert_eq!(
                completeness["status"],
                if partial { "partial" } else { "complete" },
                "{page}"
            );
            assert_eq!(page["partial"], partial, "{page}");
        }
    }
}

/// #1738: outgoing calls need a `(` outside skipped literals and comments in an opaque region.
#[test]
fn a_parenthesis_in_a_format_string_is_not_an_outgoing_gap() {
    let fixture = PublishedFixture::new(
        &[(
            "src/o.rs",
            "fn Target() {}\nfn O() {\n    Target();\n    eprintln!(\"calls f() for {x}\", x = 1);\n    json![\"g()\" /* h() */];\n}\nfn P() {\n    Target();\n    let _ = wrap!(\"g()\", hidden());\n}\n",
        )],
        &[("src/o.rs", "src/o.rs")],
    );
    for (root, gaps) in [
        ("O", json!([])),
        ("P", json!([{"path":"src/o.rs","line":9}])),
    ] {
        let page = outgoing_page(&fixture, "src/o.rs", root, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{root} {page}");
        assert_eq!(completeness["boundSites"], 1, "{root} {page}");
        assert_eq!(page["partial"], gaps != json!([]), "{root} {page}");
    }
}

/// #1738: two valid Rust 2024 sources whose real calls hide in opaque regions. A raw
/// identifier directly before an escaped literal must not shift the scan's literal boundaries,
/// and the name of a `name = value` argument to a bare `format!` stays code, since a user
/// `format!` may call it.
#[test]
fn a_hidden_call_beside_tricky_tokens_or_a_user_format_stays_a_gap() {
    let source = "macro_rules! pass { ($prefix:tt $first:literal $e:expr, $last:literal) => { $e }; }\n\
        macro_rules! format { ($fmt:literal, $fun:ident = $v:expr) => { $fun() }; }\n\
        pub fn first_target() -> i32 { 1 }\n\
        pub fn second_target() -> i32 { 1 }\n\
        pub fn caller() {\n\
        let _ = pass!(r#r\"first\\\"inside\" first_target(), \"tail\");\n\
        let _ = format!(\"unused\", second_target = 0);\n\
        }\n";
    let fixture = PublishedFixture::new(&[("src/lib.rs", source)], &[]);
    // #1802: the scan stops, unsure, at the raw identifier before the escaped literal on line 6,
    // so that line holds any name, and it is the document's first place for both names.
    for (name, line) in [("first_target", 6), ("second_target", 6)] {
        let page = incoming_page(&fixture, ("src/lib.rs", name), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{name} {page}");
        assert_eq!(completeness["gapDocuments"], 1, "{name} {page}");
        assert_eq!(
            completeness["gaps"],
            json!([{"path":"src/lib.rs","line":line}]),
            "{name} {page}"
        );
    }
}

/// #1738: `include!` compiles another file in place, so its invocation could hold any call
/// whatever its path says. A call brought in from a fragment the index does not measure
/// leaves the answer partial.
#[test]
fn an_included_fragment_could_hold_a_call() {
    for path in ["target.inc", "generated.inc"] {
        let lib = format!(
            "pub fn target() -> i32 {{ 1 }}\npub fn caller() -> i32 {{ include!(\"{path}\") }}\n"
        );
        let fragment = format!("src/{path}");
        let fixture = PublishedFixture::new(
            &[
                ("src/lib.rs", lib.as_str()),
                (fragment.as_str(), "target()\n"),
            ],
            &[],
        );
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{path} {page}");
        assert_eq!(completeness["gapDocuments"], 1, "{path} {page}");
        assert_eq!(
            completeness["gaps"],
            json!([{"path":"src/lib.rs","line":2}]),
            "{path} {page}"
        );
    }
}

/// #1738: a user macro may turn a literal into code (here, from another file, by concatenating
/// it into an identifier), so literals in any macro outside the known list stay code. A known
/// name that the document shadows with its own `macro_rules!` loses its place on the list.
#[test]
fn literals_in_user_or_shadowed_macros_could_hold_a_call() {
    for (files, gaps) in [
        (
            vec![
                (
                    "src/macros.rs",
                    "macro_rules! invoke { ($name:literal) => { ${concat(\"\", $name)}() }; }\npub fn helper() {}\n",
                ),
                (
                    "src/lib.rs",
                    "pub fn target() {}\npub fn caller() { invoke!(\"target\") }\n",
                ),
            ],
            // #1795: the parser recovers from `${…}`, so the definition's document is
            // unmeasured whole, and its expression holds any name too.
            json!([{"path":"src/lib.rs","line":2},{"path":"src/macros.rs","line":1}]),
        ),
        (
            vec![(
                "src/lib.rs",
                "macro_rules! format { ($s:literal) => { $s }; }\npub fn target() {}\npub fn caller() { let _ = format!(\"{target}\"); }\n",
            )],
            json!([{"path":"src/lib.rs","line":3}]),
        ),
    ] {
        let fixture = PublishedFixture::new(&files, &[]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_ne!(completeness["status"], "complete", "{page}");
        assert_eq!(
            completeness["gapDocuments"],
            gaps.as_array().unwrap().len(),
            "{page}"
        );
        assert_eq!(completeness["gaps"], gaps, "{page}");
    }
}

/// #1738: an `include!` whose literal names a captured document brings in that document's
/// text: it could hold a name only where that text, measured parts included, could spell it.
/// A path with `..` is not looked up (a symbolic link may lead elsewhere), and any other
/// `include!` is a gap.
#[test]
fn an_include_of_a_captured_document_could_hold_only_what_its_text_could() {
    // #1788 C3: an `include!` in item or statement position could bind in the includer, so
    // the includes here are expressions.
    let lib =
        "pub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(\"inputs.rs\"); }\n";
    for (lib, inputs, gaps) in [
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() { include!(\"inputs.rs\"); }\n",
            "pub fn helper() -> i32 { 2 }\n",
            json!([{"path":"src/lib.rs","line":2}]),
        ),
        (lib, "pub fn helper() -> i32 { 2 }\n", json!([])),
        (lib, "pub fn helper() { wrap!(other()); }\n", json!([])),
        (
            lib,
            "pub fn helper() -> i32 { target() }\n",
            json!([{"path":"src/lib.rs","line":2}]),
        ),
        (
            lib,
            "pub fn helper() { wrap!(target()); }\n",
            json!([{"path":"src/inputs.rs","line":1},{"path":"src/lib.rs","line":2}]),
        ),
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(\"sub/../inputs.rs\"); }\n",
            "pub fn helper() -> i32 { 2 }\n",
            json!([{"path":"src/lib.rs","line":2}]),
        ),
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/inputs.rs\")); }\n",
            "pub fn helper() -> i32 { 2 }\n",
            json!([{"path":"src/lib.rs","line":2}]),
        ),
    ] {
        let fixture = PublishedFixture::new(&[("src/lib.rs", lib), ("src/inputs.rs", inputs)], &[]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{lib} {inputs} {page}");
        let documents = gaps.as_array().unwrap().len();
        assert_eq!(
            completeness["gapDocuments"], documents,
            "{lib} {inputs} {page}"
        );
        if documents == 0 {
            assert_eq!(completeness["unprovenSites"], 0, "{inputs} {page}");
            assert_eq!(completeness["status"], "complete", "{inputs} {page}");
        }
    }
}

/// #1738: a call in included text belongs to the included document, never to the
/// declaration that includes it, so an `include!` in a body is always an outgoing gap,
/// whether or not its target is captured, complete or partial.
#[test]
fn an_include_in_a_body_is_always_an_outgoing_gap() {
    for (lib, piece) in [
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() -> i32 { include! { \"piece.rs\" } }\n",
            // The fixture builder needs a declaration in every document.
            "{ target() }\npub fn piece() {}\n",
        ),
        (
            "macro_rules! wrap { ($s:expr) => { $s }; }\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { include! { \"piece.rs\" } }\n",
            "{ let _ = wrap!{ 2 }; target() }\npub fn piece() {}\n",
        ),
    ] {
        let fixture = PublishedFixture::new(&[("src/lib.rs", lib), ("src/piece.rs", piece)], &[]);
        let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
        let completeness = &page["data"]["completeness"];
        let line = lib
            .lines()
            .position(|line| line.contains("include!"))
            .unwrap()
            + 1;
        assert_eq!(completeness["status"], "partial", "{page}");
        assert_eq!(
            completeness["gaps"],
            json!([{"path":"src/lib.rs","line":line}]),
            "{page}"
        );
    }
}

/// #1738: a list name renamed from a user macro (`use pass as json;`) is not the known
/// macro, so its literal stays code: here it is forwarded to `include!`.
#[test]
fn a_renamed_list_name_keeps_its_literals() {
    let fixture = PublishedFixture::new(
        &[
            (
                "src/lib.rs",
                "#[macro_use]\nmod macros;\nuse pass as json;\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { json! { \"target.inc\" } }\n",
            ),
            (
                "src/macros.rs",
                "macro_rules! pass { ($file:literal) => { include!($file) }; }\npub fn helper() {}\n",
            ),
            ("src/target.inc", "target()\n"),
        ],
        &[],
    );
    let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/lib.rs","line":5}]),
        "{page}"
    );
    // The forwarding definition's `include!($file)` has no literal to look up, so it is a
    // gap too.
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/lib.rs","line":5},{"path":"src/macros.rs","line":1}]),
        "{page}"
    );
}

/// #1738: each `include!` target is read once per answer, and the reads are bounded: ten
/// documents that each include the same ten are all read, while ten that each include ten
/// others pass the bound, and the rest stay gaps.
#[test]
fn include_reads_are_shared_and_bounded() {
    for shared in [true, false] {
        let mut files: Vec<(String, String)> = vec![(
            "src/lib.rs".into(),
            format!(
                "pub fn target() -> i32 {{ 1 }}\npub fn caller() {{\n{}}}\n",
                (0..10)
                    .map(|a| format!("    let _ = include!(\"a{a}.rs\");\n"))
                    .collect::<String>()
            ),
        )];
        for a in 0..10 {
            let names: Vec<String> = (0..10)
                .map(|b| {
                    if shared {
                        format!("b{b}")
                    } else {
                        format!("b{a}_{b}")
                    }
                })
                .collect();
            files.push((
                format!("src/a{a}.rs"),
                names
                    .iter()
                    .map(|name| format!("const _: () = include!(\"{name}.rs\");\n"))
                    .chain([format!("pub fn a{a}() {{}}\n")])
                    .collect(),
            ));
            for name in names {
                files.push((
                    format!("src/{name}.rs"),
                    format!("pub fn f_{name}() {{}}\n"),
                ));
            }
        }
        files.sort();
        files.dedup();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let fixture = PublishedFixture::new(&files, &[]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        let completeness = &page["data"]["completeness"];
        if shared {
            assert_eq!(completeness["gapDocuments"], 0, "{page}");
            assert_eq!(completeness["status"], "complete", "{page}");
        } else {
            assert_eq!(completeness["status"], "partial", "{page}");
            assert!(completeness["gapDocuments"].as_u64().unwrap() > 0, "{page}");
        }
    }
}

/// #1738: a user macro may forward any string literal to `include!` (here one with a space
/// in it), emit a call from an identifier or with no argument at all, and a listed name
/// qualified by another crate is a user macro too. Incoming and outgoing answers stay partial.
#[test]
fn user_macros_could_hold_a_site_whatever_their_arguments() {
    for (lib, incoming, outgoing) in [
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() -> i32 { relay! { \"code parts/piece.inc\" } }\n",
            true,
            true,
        ),
        (
            "macro_rules! relay { ($f:ident) => { $f() }; }\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { relay! { target } }\n",
            true,
            true,
        ),
        (
            "macro_rules! relay { ($x:literal) => { target() + $x }; }\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { relay! { 1 } }\n",
            true,
            true,
        ),
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() -> i32 { helper::json! { \"piece.inc\" } }\n",
            true,
            true,
        ),
        (
            "pub fn target() -> i32 { 1 }\npub fn caller() -> i32 { helper::params! { \"piece.inc\" } }\n",
            true,
            true,
        ),
    ] {
        let fixture = PublishedFixture::new(&[("src/lib.rs", lib)], &[]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        assert_eq!(
            page["data"]["completeness"]["status"] != "complete",
            incoming,
            "{lib} {page}"
        );
        let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
        let line = lib
            .lines()
            .position(|line| line.contains("caller"))
            .unwrap()
            + 1;
        assert_eq!(
            page["data"]["completeness"]["gaps"],
            json!([{"path":"src/lib.rs","line":line}]),
            "{lib} {page}"
        );
        assert_eq!(page["partial"], outgoing, "{lib} {page}");
    }
}

/// #1738: a chain of five `include!`s passes the four-deep bound, even when the documents of
/// the chain were read first and cached at a greater remaining depth.
#[test]
fn an_include_chain_past_the_depth_bound_is_a_gap() {
    let mut files: Vec<(String, String)> = vec![
        (
            "src/lib.rs".into(),
            "pub fn target() -> i32 { 1 }\nconst _: i32 = include!(\"a0.rs\");\n".into(),
        ),
        (
            "src/leaf.rs".into(),
            "pub fn leaf() -> i32 { target() }\n".into(),
        ),
    ];
    for a in 0..4 {
        let next = if a == 3 {
            "leaf".to_owned()
        } else {
            format!("a{}", a + 1)
        };
        files.push((
            format!("src/a{a}.rs"),
            format!("const _: i32 = include!(\"{next}.rs\");\npub fn a{a}() {{}}\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let fixture = PublishedFixture::new(&files, &[]);
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
    // `a0.rs` to `a3.rs` reach `leaf.rs` within four edges; `lib.rs` needs five.
    assert_eq!(page["data"]["completeness"]["gapDocuments"], 5, "{page}");
}

/// #1738: a document that rebinds a known crate's name (`mod serde_json`, `use helper as
/// serde_json;`, `mod std`) proves no listed macro or `include!`, qualified or not, so
/// `serde_json::json!` and `std::include!` there are user macros.
#[test]
fn a_rebound_crate_name_proves_no_macro() {
    for (lib, files) in [
        (
            "mod serde_json { pub(crate) use helper::relay as json; }\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { serde_json::json! { \"target.inc\" } }\n",
            vec![],
        ),
        (
            "use helper as serde_json;\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { serde_json::json! { \"target.inc\" } }\n",
            vec![],
        ),
        (
            "mod std { pub(crate) use helper::redirect as include; }\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { std::include! { \"target.rs\" } }\n",
            vec![("src/target.rs", "pub fn other() -> i32 { 2 }\n")],
        ),
    ] {
        let mut sources = vec![("src/lib.rs", lib)];
        sources.extend(files);
        let fixture = PublishedFixture::new(&sources, &[]);
        let gaps = json!([{"path":"src/lib.rs","line":3}]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        assert_eq!(page["data"]["completeness"]["gaps"], gaps, "{lib} {page}");
        let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
        assert_eq!(page["data"]["completeness"]["gaps"], gaps, "{lib} {page}");
    }
}

/// #1738: an included file is expanded in its includer's scope, so where the includer does
/// not prove every name (`use helper::json;`), nothing in the included text is proved.
#[test]
fn an_included_file_inherits_its_includers_bindings() {
    let fixture = PublishedFixture::new(
        &[
            (
                "src/lib.rs",
                "use helper::json;\npub fn target() -> i32 { 1 }\npub fn caller() { let _ = include! { \"wrapper.rs\" }; }\n",
            ),
            (
                "src/wrapper.rs",
                "pub fn wrapped() -> i32 { json! { \"target.inc\" } }\n",
            ),
        ],
        &[],
    );
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/lib.rs","line":3}]),
        "{page}"
    );
}

/// #1738: an `include!` target's summary merges each child once, however often the target
/// includes it, and the words merged per answer are bounded: past the bound the include is a
/// gap.
#[test]
fn include_summaries_merge_each_child_once_within_a_bound() {
    let repeated: String =
        std::iter::repeat_n("const _: () = include!(\"small.rs\");\n", 1000).collect();
    let many: String = (0..17_000).map(|n| format!("w{n} ")).collect();
    let big = format!("m! {{ {many} }}\npub fn big() {{}}\n");
    for (mid, extra, gaps) in [
        (
            format!("{repeated}pub fn mid() {{}}\n"),
            // At least 9 words in each mask: 1,000 unmerged copies would pass the bound.
            (
                "src/small.rs",
                "pub fn small() { let _ = (a1, a2, a3, a4, a5, a6, a7, a8, a9); }\n".to_owned(),
            ),
            json!([]),
        ),
        (
            "const _: () = include!(\"big.rs\");\npub fn mid() {}\n".to_owned(),
            ("src/big.rs", big.clone()),
            json!([{"path":"src/lib.rs","line":2}]),
        ),
    ] {
        let fixture = PublishedFixture::new(
            &[
                (
                    "src/lib.rs",
                    "pub fn target() -> i32 { 1 }\nconst _: () = include!(\"mid.rs\");\n",
                ),
                ("src/mid.rs", mid.as_str()),
                (extra.0, extra.1.as_str()),
            ],
            &[],
        );
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        assert_eq!(page["data"]["completeness"]["gaps"], gaps, "{page}");
    }
}

/// #1738: each leaf of a grouped `use` tree is judged by its own root, and a `use` this reader
/// cannot read whole (here, past its window) proves nothing.
#[test]
fn grouped_and_overlong_uses_prove_nothing_they_do_not_show() {
    let long = format!(
        "use helper::{{{}serde_json}};\n",
        (0..1500).map(|n| format!("a{n}, ")).collect::<String>()
    );
    for (header, call) in [
        (
            "use {core::mem, helper::serde_json};\n",
            "serde_json::json!",
        ),
        ("use {core::mem, helper::json};\n", "json!"),
        ("use helper::json;\n", "json!"),
        (long.as_str(), "serde_json::json!"),
    ] {
        let lib = format!(
            "{header}pub fn target() -> i32 {{ 1 }}\npub fn caller() -> i32 {{ {call} {{ \"target.inc\" }} }}\n"
        );
        let fixture = PublishedFixture::new(&[("src/lib.rs", lib.as_str())], &[]);
        let gaps = json!([{"path":"src/lib.rs","line":3}]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        assert_eq!(
            page["data"]["completeness"]["gaps"], gaps,
            "{header} {page}"
        );
        let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
        assert_eq!(
            page["data"]["completeness"]["gaps"], gaps,
            "{header} {page}"
        );
    }
    // A grouped import also leaves the includer unclean for what it includes.
    let fixture = PublishedFixture::new(
        &[
            (
                "src/lib.rs",
                "use {core::mem, helper::json};\npub fn target() -> i32 { 1 }\npub fn caller() { let _ = include! { \"wrapper.rs\" }; }\n",
            ),
            (
                "src/wrapper.rs",
                "pub fn wrapped() -> i32 { json! { \"target.inc\" } }\n",
            ),
        ],
        &[],
    );
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/lib.rs","line":3}]),
        "{page}"
    );
}

/// #1738: a reference probe's gap sample is the line its placeholder's `{` is on, whatever
/// line continuations come before or inside the placeholder. (A comment on line 1 would be
/// the sample if the document were probed whole.)
#[test]
fn a_placeholder_after_a_line_continuation_is_reported_on_its_line() {
    // Continuations before the `{` (sample on its line 4), and inside the placeholder,
    // between its `{` on line 3 and its name on line 5 (sample at the `{`).
    for (text, line) in [
        (
            "// LIMIT\npub fn f() -> String {\n    format!(\"abc\\\n        {LIMIT}\")\n}\n",
            4,
        ),
        (
            "// LIMIT\npub fn f() -> String {\n    format!(\"{:\\\n        \\\n        LIMIT$}\", 1)\n}\n",
            3,
        ),
    ] {
        placeholder_sample(text, line);
    }
}

fn placeholder_sample(text: &str, line: u64) {
    use crate::graph_query::GraphDirection::Callers;
    let fixture = PublishedFixture::new(
        &[
            ("defs/limit.rs", "pub const LIMIT: usize = 1;\n"),
            ("src/a.rs", text),
        ],
        &[],
    );
    let limit = fixture.declaration("defs/limit.rs", "LIMIT");
    let relation = fixture
        .store
        .evidence_response()
        .unwrap()
        .mcp_producer_references(
            fixture.pin,
            None,
            Callers,
            &[limit],
            &Default::default(),
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(
        relation.unmeasured.samples,
        [crate::store::unmeasured::UnmeasuredPlace {
            path: "src/a.rs".into(),
            line
        }],
        "{text}"
    );
}

/// #1738: every `include!` lookup counts against the answer's bound, found or not: after 64
/// distinct missing targets, a target that could be read is a gap too.
#[test]
fn include_lookups_are_bounded_found_or_not() {
    let missing: String = (0..64)
        .map(|n| format!("const _: () = include!(\"missing{n}.rs\");\n"))
        .collect();
    let a = format!("{missing}pub fn a() {{}}\n");
    let fixture = PublishedFixture::new(
        &[
            ("src/a.rs", a.as_str()),
            ("src/inputs.rs", "pub fn helper() -> i32 { 2 }\n"),
            (
                "src/lib.rs",
                "pub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(\"inputs.rs\"); }\n",
            ),
        ],
        &[],
    );
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/a.rs","line":1},{"path":"src/lib.rs","line":2}]),
        "{page}"
    );
}

/// #1788: a fixture's `src/lib.rs` body, its other files, and the text on the line expected
/// to be its first gap.
type MacroCase<'a> = (String, Vec<(&'a str, &'a str)>, &'a str);

/// #1788: the incoming-calls completeness of `target` in `src/lib.rs` over `files`.
fn target_completeness(files: &[(&str, &str)]) -> Value {
    let fixture = PublishedFixture::new(files, &[]);
    incoming_page(&fixture, ("src/lib.rs", "target"), 50, false)["data"]["completeness"].clone()
}

/// The 1-based line of the first line of `text` that contains `marker`.
fn line_of(text: &str, marker: &str) -> u64 {
    u64::try_from(text.lines().position(|line| line.contains(marker)).unwrap() + 1).unwrap()
}

/// #1788 (7.1): a literal in a literal-inert local macro, a qualified ecosystem macro, or a
/// list macro in a document whose `macro_use` words are identifiers or whose `if !(…)` is the
/// operator, cannot hold an unrelated call: incoming calls are `complete`. Outgoing calls of
/// the invoking declaration still count an inert macro as a user macro.
#[test]
fn literal_inert_and_qualified_macros_leave_unrelated_calls_complete() {
    const TARGET: &str = "pub fn target() -> i32 { 1 }\n";
    for (body, invocation) in [
        // P1, `selected_ensure!`.
        (
            "macro_rules! ensure_that { ($c:expr, $($m:tt)+) => { if !$c { return Err(format!($($m)+)); } }; }\npub fn caller(x: bool) -> Result<(), String> {\n    ensure_that!(x, \"piece.inc {}\", 1);\n    Ok(())\n}\n",
            Some("ensure_that!(x"),
        ),
        // P2, transitive.
        (
            "macro_rules! inner { ($s:literal) => { let _ = format!($s); }; }\nmacro_rules! outer { ($s:literal) => { inner!($s); }; }\npub fn caller() {\n    outer!(\"piece.inc\");\n}\n",
            Some("outer!(\""),
        ),
        // P3, self-recursive.
        (
            "macro_rules! each { () => {}; ($s:literal $(, $r:literal)*) => { let _ = $s; each!($($r),*); }; }\npub fn caller() {\n    each!(\"piece.inc\", \"other.inc\");\n}\n",
            Some("each!(\"piece"),
        ),
        // P4, function-local, with a block.
        (
            "pub fn caller() -> i32 {\n    macro_rules! expired { ($label:literal, $body:block) => { { let _ = $label; $body } }; }\n    expired!(\"piece.inc\", { 1 })\n}\n",
            Some("expired!(\""),
        ),
        // P5, generated test items.
        (
            "macro_rules! per_tool { ($($name:ident => $lit:literal),* $(,)?) => { $( #[test] fn $name() { helper($lit); } )* }; }\npub fn helper(_: &str) {}\nper_tool! { first => \"piece.inc\", second => \"other.inc\" }\n",
            None,
        ),
        // P6, a re-export is harmless.
        (
            "macro_rules! m { ($s:literal) => { let _ = $s; }; }\npub(crate) use m;\npub fn caller() {\n    m!(\"piece.inc\");\n}\n",
            Some("m!(\"piece"),
        ),
        (
            "macro_rules! m { ($s:literal) => { let _ = $s; }; }\nmod inner {\n    use crate::other::m;\n    pub fn caller() {\n        m!(\"piece.inc\");\n    }\n}\n",
            None,
        ),
        // P7, qualified ecosystem macros.
        (
            "pub async fn caller(f: impl std::future::Future<Output = ()>) {\n    tokio::select! { _ = f => { let _ = \"piece.inc\"; } }\n}\n",
            None,
        ),
        (
            "pub async fn caller() {\n    let _ = ::tokio::join!(async { \"piece.inc\" });\n}\n",
            None,
        ),
        (
            "pub fn caller() {\n    let _ = tracing::info_span!(\"piece.inc\");\n}\n",
            None,
        ),
        // P8, C2. A `macro_use` word in a macro's tokens still counts (N13), so the
        // identifier stays outside `json!`.
        (
            "pub struct Flags { pub macro_use: bool }\npub fn caller(flags: &Flags) -> serde_json::Value {\n    let macro_use = flags.macro_use;\n    let _ = macro_use;\n    serde_json::json!([\"piece.inc\"])\n}\n",
            None,
        ),
        // P9, C1.
        (
            "pub fn caller(x: &str) -> serde_json::Value {\n    serde_json::json!([if !(x.contains(\"piece.inc\")) { 1 } else { 2 }])\n}\n",
            None,
        ),
        // `thread_local!` at item level, with a qualified list macro elsewhere.
        (
            "thread_local! { static X: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }\npub fn caller() -> serde_json::Value {\n    serde_json::json!([\"piece.inc\"])\n}\n",
            None,
        ),
        // An untrusted macro in expression position, with a list macro elsewhere.
        (
            "pub fn caller() -> serde_json::Value {\n    let _ = other!(x);\n    serde_json::json!([\"piece.inc\"])\n}\n",
            None,
        ),
    ] {
        let lib = format!("{TARGET}{body}");
        let files = [
            ("src/lib.rs", lib.as_str()),
            ("src/piece.inc", "target()\n"),
        ];
        let completeness = target_completeness(&files);
        assert_eq!(completeness["status"], "complete", "{lib} {completeness}");
        assert_eq!(completeness["gapDocuments"], 0, "{lib} {completeness}");
        if let Some(invocation) = invocation {
            // A literal-inert macro is still a user macro for calls inside a declaration.
            let fixture = PublishedFixture::new(&files, &[]);
            let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
            assert_eq!(page["partial"], true, "{lib} {page}");
            let line = line_of(&lib, invocation);
            let first = page["data"]["completeness"]["gaps"][0]["line"]
                .as_u64()
                .unwrap();
            assert!(first <= line, "{lib} {page}");
        }
    }
    // P1 with the target as an argument identifier: partial at the invocation.
    let lib = "pub fn target() -> i32 { 1 }\nmacro_rules! ensure_that { ($c:expr, $($m:tt)+) => { if !$c { return Err(format!($($m)+)); } }; }\npub fn caller() -> Result<(), String> {\n    ensure_that!(target() > 0, \"message\");\n    Ok(())\n}\n";
    let completeness = target_completeness(&[("src/lib.rs", lib)]);
    assert_eq!(completeness["status"], "partial", "{completeness}");
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/lib.rs","line":4}]),
        "{completeness}"
    );
}

/// #1788 P10: an inert macro forwarding `"{LIMIT}"` to `format!` still leaves a references
/// gap at the placeholder's `{`.
#[test]
fn an_inert_macros_placeholder_is_still_a_reference_gap() {
    placeholder_sample(
        "// LIMIT\nmacro_rules! say { ($s:literal) => { format!($s) }; }\npub fn f() -> String {\n    say!(\"{LIMIT}\")\n}\n",
        4,
    );
}

/// #1788 (7.2): programs stable Rust accepts in which a literal, or a module a macro loads,
/// could bring in a call of `target` without spelling it. Each keeps the invoking document
/// `partial` at the first place that could hold it; the scanner tests show the invocation
/// itself is charged.
#[test]
fn literals_a_macro_could_forward_stay_partial() {
    const TARGET: &str = "pub fn target() -> i32 { 1 }\n";
    let cases: Vec<MacroCase<'_>> = vec![
        // N1, transitive forwarding into `include!`, two and three deep.
        (
            "macro_rules! inner { ($s:literal) => { include!($s) }; }\nmacro_rules! outer { ($s:literal) => { inner!($s) }; }\npub fn caller() -> i32 { outer!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "macro_rules! a { ($s:literal) => { include!($s) }; }\nmacro_rules! b { ($s:literal) => { a!($s) }; }\nmacro_rules! c { ($s:literal) => { b!($s) }; }\npub fn caller() -> i32 { c!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // N2.
        (
            "macro_rules! fwd { ($x:tt) => { include!($x) }; }\npub fn caller() -> i32 { fwd!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // N3, through a local forwarder that is not inert, and through one from elsewhere.
        (
            "macro_rules! relay { ($s:literal) => { include!($s) }; }\nmacro_rules! wrap { ($($t:tt)*) => { relay!($($t)*) }; }\npub fn caller() -> i32 { wrap!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "use crate::fwd::relay;\nmacro_rules! wrap { ($($t:tt)*) => { relay!($($t)*) }; }\npub fn caller() -> i32 { wrap!(\"code parts/piece.inc\") }\n".into(),
            vec![(
                "src/fwd.rs",
                "macro_rules! relay { ($s:literal) => { include!($s) }; }\npub(crate) use relay;\npub fn helper() {}\n",
            )],
            "pub fn caller",
        ),
        // N4, assembled invocations.
        (
            "macro_rules! m { ($a:tt, $c:tt) => { $a ! $c }; }\npub fn caller() -> i32 { m!(include, (\"code parts/piece.inc\")) }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "macro_rules! m { ($b:tt, $a:ident, $c:tt) => { $a $b $c }; }\npub fn caller() -> i32 { m!(!, include, (\"code parts/piece.inc\")) }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "macro_rules! m { ($($t:tt),*) => { $($t)* }; }\npub fn caller() -> i32 { m!(include, !, (\"code parts/piece.inc\")) }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // N5, metavariable paths.
        (
            "macro_rules! m { ($m:ident, $s:literal) => { $m!($s) }; }\npub fn caller() -> i32 { m!(include, \"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "#[macro_export]\nmacro_rules! fwd { ($s:literal) => { include!($s) }; }\nmacro_rules! m { ($s:literal) => { $crate::fwd!($s) }; }\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "macro_rules! m { ($i:ident, $s:literal) => { $i::json!($s) }; }\npub fn caller() -> i32 { m!(helper, \"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // N6, concatenation and a nested definition.
        (
            "macro_rules! m { ($s:literal) => { include!(concat!($s, \".inc\")) }; }\npub fn caller() -> i32 { m!(\"code parts/piece\") }\n".into(),
            vec![],
            "macro_rules! m",
        ),
        (
            "macro_rules! m { ($s:literal) => { macro_rules! n { () => { include!($s) } } }; }\nm!(\"code parts/piece.inc\");\npub fn caller() -> i32 { n!() }\n".into(),
            vec![],
            "m!(\"code",
        ),
        // N7, attributes.
        (
            "macro_rules! m { ($s:literal) => { #[path = $s] mod x; }; }\nm!(\"code.inc\");\npub fn caller() -> i32 { x::f() }\n".into(),
            vec![],
            "macro_rules! m",
        ),
        // N8, resolution.
        (
            "pub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\nmacro_rules! m { ($s:literal) => { $s }; }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "pub fn other() -> i32 { macro_rules! m { ($s:literal) => { $s }; } m!(1) }\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "macro_rules! m { ($s:literal) => { $s }; }\npub(crate) use m;\npub fn caller() -> i32 { crate::m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "#[cfg(any())]\nmacro_rules! m { ($s:literal) => { $s }; }\nuse crate::fwd::m;\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![(
                "src/fwd.rs",
                "macro_rules! m { ($s:literal) => { include!($s) }; }\npub(crate) use m;\npub fn helper() {}\n",
            )],
            "pub fn caller",
        ),
        (
            "macro_rules! m { ($s:literal) => { $s }; }\nmacro_rules! m { ($s:literal) => { include!($s) }; }\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "cfg_if::cfg_if! { if #[cfg(all())] { macro_rules! m { ($s:literal) => { include!($s) }; } } }\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // N9: a macro-expanded definition between the inert one and its invocation. Stable
        // rustc 1.98.1 rejects this program (E0659); C3 keeps it partial anyway.
        (
            "macro_rules! m { ($s:literal) => { $s }; }\ncrate::define!();\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![(
                "src/fwd.rs",
                "#[macro_export]\nmacro_rules! define { () => { macro_rules! m { ($s:literal) => { include!($s) } } }; }\npub fn helper() {}\n",
            )],
            "pub fn caller",
        ),
        // N11, a poisoned document.
        (
            "use helper as serde_json;\nmacro_rules! m { ($s:literal) => { format!($s) }; }\npub fn caller() -> String { m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // T1: a repetition could extend a fixed path with a qualifier (Prime2 on #1799).
        (
            "macro_rules! run { ($file:literal $(, $q:ident)?) => { $($q ::)? std::stringify!($file) }; }\npub fn caller() -> &'static str { let x = run!(\"code parts/piece.inc\", fwd); x }\n".into(),
            vec![(
                "src/fwd.rs",
                "pub mod std { pub use crate::forward as stringify; }\npub fn helper() {}\n",
            )],
            "pub fn caller",
        ),
        // N12, B qualification.
        (
            "pub fn caller() -> i32 { helper::select! { \"code parts/piece.inc\" } }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "pub fn caller() -> i32 { select! { \"code parts/piece.inc\" } }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "use tokio::select;\npub fn caller() -> i32 { select! { \"code parts/piece.inc\" } }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "mod tokio { pub use helper::relay as select; }\npub fn caller() -> i32 { tokio::select! { \"code parts/piece.inc\" } }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "use {core::mem, helper::tokio};\npub fn caller() -> i32 { tokio::select! { \"code parts/piece.inc\" } }\n".into(),
            vec![],
            "pub fn caller",
        ),
        // N13, C1 and C2 limits.
        (
            "macro_rules! r#if { ($s:literal) => { include!($s) }; }\npub fn caller() -> i32 { r#if!(\"code parts/piece.inc\") }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "#[cfg_attr(all(), macro_use)]\nextern crate helper;\npub fn caller() -> serde_json::Value { serde_json::json!([\"code parts/piece.inc\"]) }\n".into(),
            vec![],
            "pub fn caller",
        ),
        (
            "pub fn caller() -> serde_json::Value { let _ = other! { macro_use }; serde_json::json!([\"code parts/piece.inc\"]) }\n".into(),
            vec![],
            "pub fn caller",
        ),
    ];
    for (body, extra, first) in cases {
        let lib = format!("{TARGET}{body}");
        let mut files = vec![
            ("src/lib.rs", lib.as_str()),
            ("src/code parts/piece.inc", "target()\n"),
            ("src/code.inc", "pub fn f() -> i32 { target() }\n"),
        ];
        files.extend(extra);
        let completeness = target_completeness(&files);
        // #1795: a kept literal alone leaves the answer `textual`; never `complete`.
        assert_ne!(completeness["status"], "complete", "{lib} {completeness}");
        let line = sampled_line(&lib, line_of(&lib, first));
        assert!(
            completeness["gaps"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"src/lib.rs","line":line})),
            "{lib} {completeness}"
        );
    }
}

/// #1788 N14 to N17, Prime2's four holes: each keeps the invoking document `partial`, with the
/// gap at the invocation.
#[test]
fn prime2s_four_fallback_holes_stay_partial() {
    const TARGET: &str = "pub fn target() -> i32 { 1 }\n";
    let cases: Vec<(String, Vec<(&str, &str)>)> = vec![
        // N14, shadowing through `#[macro_use] mod`, out of line and inline.
        (
            "macro_rules! m { ($s:literal) => { $s }; }\n#[macro_use]\nmod fwd;\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![(
                "src/fwd.rs",
                "macro_rules! m { ($s:literal) => { include!($s) }; }\npub fn helper() {}\n",
            )],
        ),
        (
            "macro_rules! m { ($s:literal) => { $s }; }\n#[macro_use]\nmod fwd { macro_rules! m { ($s:literal) => { include!($s) }; } pub fn helper() {} }\npub fn caller() -> i32 { m!(\"code parts/piece.inc\") }\n".into(),
            vec![],
        ),
        // N15, qualifier stripping.
        (
            "macro_rules! strip { (tokio :: $($t:tt)*) => { $($t)* }; }\npub fn caller() -> i32 { strip!(tokio::select!(\"code parts/piece.inc\")) }\n".into(),
            vec![],
        ),
        (
            "macro_rules! strip { (tokio :: $e:expr) => { $e }; }\npub fn caller() -> i32 { strip!(tokio::select!(\"code parts/piece.inc\")) }\n".into(),
            vec![],
        ),
        (
            "macro_rules! strip { ($q:ident $c:tt $($t:tt)*) => { $($t)* }; }\npub fn caller() -> i32 { strip!(tokio :: select!(\"code parts/piece.inc\")) }\n".into(),
            vec![],
        ),
        // N16, a forwarded `#[path]` item.
        (
            "macro_rules! items { ($($i:item)*) => { $($i)* }; }\npub fn caller() -> i32 { items! { #[path = \"code.inc\"] mod hidden; } hidden::f() }\n".into(),
            vec![],
        ),
        (
            "macro_rules! items { ($($i:item)*) => { $($i)* }; }\npub fn caller() -> i32 { items! { #[cfg_attr(all(), path = \"code.inc\")] mod hidden; } hidden::f() }\n".into(),
            vec![],
        ),
        // N17, `async!` in edition 2015, and the `try!` and `dyn!` controls.
        (
            "macro_rules! async { ($s:literal) => { include!($s) }; }\npub fn caller() -> i32 { async!(\"code parts/piece.inc\") }\n".into(),
            vec![("Cargo.toml", "[package]\nname = \"e2015\"\nversion = \"0.1.0\"\nedition = \"2015\"\n")],
        ),
        (
            "macro_rules! try { ($s:literal) => { include!($s) }; }\npub fn caller() -> i32 { try!(\"code parts/piece.inc\") }\n".into(),
            vec![("Cargo.toml", "[package]\nname = \"e2015\"\nversion = \"0.1.0\"\nedition = \"2015\"\n")],
        ),
        (
            "macro_rules! dyn { ($s:literal) => { include!($s) }; }\npub fn caller() -> i32 { dyn!(\"code parts/piece.inc\") }\n".into(),
            vec![("Cargo.toml", "[package]\nname = \"e2015\"\nversion = \"0.1.0\"\nedition = \"2015\"\n")],
        ),
    ];
    for (body, extra) in cases {
        let lib = format!("{TARGET}{body}");
        let mut files = vec![
            ("src/lib.rs", lib.as_str()),
            ("src/code parts/piece.inc", "target()\n"),
            ("src/code.inc", "pub fn f() -> i32 { target() }\n"),
        ];
        files.extend(extra.iter().copied());
        let completeness = target_completeness(&files);
        // #1795: a kept literal alone leaves the answer `textual`; never `complete`.
        assert_ne!(completeness["status"], "complete", "{lib} {completeness}");
        // Edition 2015's macro names may not parse as Rust 2024 here, so for N17 only the
        // status is pinned.
        if extra.is_empty() || extra[0].0 != "Cargo.toml" {
            let invocation = line_of(&lib, "pub fn caller");
            let line = sampled_line(&lib, invocation);
            assert!(
                completeness["gaps"]
                    .as_array()
                    .unwrap()
                    .contains(&json!({"path":"src/lib.rs","line":line})),
                "{lib} {completeness}"
            );
            // Outgoing calls of the invoking declaration stay partial at the invocation.
            let fixture = PublishedFixture::new(&files, &[]);
            let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
            assert_eq!(
                page["data"]["completeness"]["gaps"],
                json!([{"path":"src/lib.rs","line":invocation}]),
                "{lib} {page}"
            );
        }
    }
}

/// #1788 N18 to N22 and their #1738 variants: a macro that could generate a binding, or load
/// a module file, keeps the invoking document `partial`.
#[test]
fn generated_bindings_and_module_loads_stay_partial() {
    const TARGET: &str = "pub fn target() -> i32 { 1 }\n";
    let forwarder = (
        "src/fwd.rs",
        "#[macro_export]\nmacro_rules! select { ($p:literal) => { include!($p) }; }\n#[macro_export]\nmacro_rules! stringify { ($p:literal) => { include!($p) }; }\n#[macro_export]\nmacro_rules! json { ($p:literal) => { include!($p) }; }\npub fn helper() {}\n",
    );
    let cases: Vec<MacroCase<'_>> = vec![
        // N18, a generated binding for a qualifier, and its variants.
        (
            "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }\nshadow!(tokio);\npub fn caller() -> i32 {\n    tokio::select!(\"code parts/piece.inc\")\n}\n".into(),
            vec![forwarder],
            "macro_rules! shadow",
        ),
        (
            "use crate::shadows::shadow;\nshadow!(tokio);\npub fn caller() -> i32 {\n    tokio::select!(\"code parts/piece.inc\")\n}\n".into(),
            vec![
                forwarder,
                (
                    "src/shadows.rs",
                    "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }\npub(crate) use shadow;\npub fn helper() {}\n",
                ),
            ],
            "tokio::select!",
        ),
        (
            "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }\npub fn caller() -> i32 {\n    shadow!(tokio);\n    tokio::select!(\"code parts/piece.inc\")\n}\n".into(),
            vec![forwarder],
            "macro_rules! shadow",
        ),
        (
            "macro_rules! pass { ($($t:tt)*) => { $($t)* }; }\nuse crate::shadows::shadow;\npass!(shadow!(tokio););\npub fn caller() -> i32 {\n    tokio::select!(\"code parts/piece.inc\")\n}\n".into(),
            vec![
                forwarder,
                (
                    "src/shadows.rs",
                    "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::select; } }; }\npub(crate) use shadow;\npub fn helper() {}\n",
                ),
            ],
            "tokio::select!",
        ),
        (
            "macro_rules! shadow { ($name:ident) => { mod $name { pub(crate) use crate::json; } }; }\nshadow!(serde_json);\npub fn caller() -> i32 {\n    serde_json::json!(\"code parts/piece.inc\")\n}\n".into(),
            vec![forwarder],
            "macro_rules! shadow",
        ),
        // N19, a generated binding inside an inert-looking transcriber.
        (
            "macro_rules! wrap { ($alias:ident, $file:literal) => { mod $alias { pub(crate) use crate::stringify; } std::stringify!($file) }; }\npub fn caller() -> i32 {\n    wrap!(std, \"code parts/piece.inc\")\n}\n".into(),
            vec![forwarder],
            "macro_rules! wrap",
        ),
        // N20, an out-of-line module from a macro; `hidden.rs` is not captured.
        (
            "macro_rules! load { (\"piece\") => { mod hidden; }; }\nload!(\"piece\");\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "macro_rules! load",
        ),
        (
            "macro_rules! load { () => { mod hidden; }; }\nload!();\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "macro_rules! load",
        ),
        (
            "macro_rules! items { ($($i:item)*) => { $($i)* }; }\nitems! { mod hidden; }\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "items! {",
        ),
        (
            "macro_rules! load { ($n:ident) => { mod $n; }; }\nload!(hidden);\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "macro_rules! load",
        ),
        // C4 charges the invocation itself: here it comes before the definition.
        (
            "crate::load!();\n#[macro_export]\nmacro_rules! load { () => { mod hidden; }; }\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "crate::load!();",
        ),
        // N21, `include!` in item position: the included text binds in the includer's scope.
        (
            "include!(\"defs.rs\");\npub fn caller() -> i32 {\n    serde_json::json!(\"code parts/piece.inc\")\n}\n".into(),
            vec![
                forwarder,
                (
                    "src/defs.rs",
                    "mod serde_json { pub use crate::json; }\npub fn defs() {}\n",
                ),
            ],
            "include!(\"defs.rs\")",
        ),
        // N22, keywords through captures, and the variants.
        (
            "macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nload!(mod, hidden);\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "load!(mod, hidden)",
        ),
        (
            "macro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nload!(mod, tokio);\npub fn caller() -> i32 {\n    tokio::select!(\"code parts/piece.inc\")\n}\n".into(),
            vec![("src/tokio.rs", "pub(crate) use crate::select;\npub fn helper() {}\n"), forwarder],
            "load!(mod, tokio)",
        ),
        (
            "macro_rules! load { ($k:ident, $n:ident) => { $k $n; }; }\nmacro_rules! outer { ($k:ident, $n:ident) => { load!($k, $n); }; }\nouter!(mod, tokio);\npub fn caller() -> i32 {\n    tokio::select!(\"code parts/piece.inc\")\n}\n".into(),
            vec![("src/tokio.rs", "pub(crate) use crate::select;\npub fn helper() {}\n"), forwarder],
            "outer!(mod, tokio)",
        ),
        (
            "macro_rules! load { ($keyword:tt, $name:ident) => { $keyword $name; }; }\nload!(mod, hidden);\npub fn caller() -> i32 { hidden::f() }\n".into(),
            vec![],
            "load!(mod, hidden)",
        ),
        (
            "thread_local! { static X: i32 = { #[path = \"code.inc\"] mod hidden; hidden::f() }; }\npub fn caller() -> i32 { X.with(|x| *x) }\n".into(),
            vec![],
            "thread_local!",
        ),
    ];
    for (body, extra, first) in cases {
        let lib = format!("{TARGET}{body}");
        let mut files = vec![
            ("src/lib.rs", lib.as_str()),
            ("src/code parts/piece.inc", "target()\n"),
            ("src/code.inc", "pub fn f() -> i32 { target() }\n"),
        ];
        files.extend(extra);
        let completeness = target_completeness(&files);
        // #1795: a kept literal alone leaves the answer `textual`; never `complete`.
        assert_ne!(completeness["status"], "complete", "{lib} {completeness}");
        let line = sampled_line(&lib, line_of(&lib, first));
        assert!(
            completeness["gaps"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"src/lib.rs","line":line})),
            "{lib} {completeness}"
        );
    }
}

/// #1788 N10: an included file's local macros count only from a clean includer, and an
/// includer's own definition never proves an invocation in the included text.
#[test]
fn included_local_macros_follow_the_includer() {
    for (lib, inputs) in [
        (
            "use helper::json;\npub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(\"inputs.rs\"); }\n",
            "macro_rules! m { ($s:literal) => { json!($s) }; }\npub fn helper() { let _ = m!(\"code parts/piece.inc\"); }\n",
        ),
        (
            "macro_rules! m { ($s:literal) => { $s }; }\npub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(\"inputs.rs\"); }\n",
            "pub fn helper() { let _ = m!(\"code parts/piece.inc\"); }\n",
        ),
    ] {
        let completeness = target_completeness(&[
            ("src/lib.rs", lib),
            ("src/inputs.rs", inputs),
            ("src/code parts/piece.inc", "target()\n"),
        ]);
        // #1795: a kept literal alone leaves the answer `textual`; never `complete`.
        assert_ne!(completeness["status"], "complete", "{lib} {completeness}");
        assert!(
            completeness["gaps"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"src/lib.rs","line":line_of(lib, "include!")})),
            "{lib} {completeness}"
        );
    }
}

/// #1788 A5 (7.3): the bounds on local macros apply per document, an `include!` target
/// included.
#[test]
fn local_macro_bounds_apply_per_document() {
    let many = |count: usize, prefix: &str| -> String {
        let mut text: String = (0..count)
            .map(|n| format!("macro_rules! {prefix}{n} {{ ($s:literal) => {{ $s }}; }}\n"))
            .collect();
        text.push_str(&format!("pub fn {prefix}_caller() {{\n"));
        for n in 0..count {
            text.push_str(&format!(
                "    let _ = {prefix}{n}!(\"code parts/piece.inc\");\n"
            ));
        }
        text.push_str("}\n");
        text
    };
    // B1: 64 definitions are read, the 65th is not.
    for (count, gaps) in [(64, 0), (65, 1)] {
        let lib = format!("pub fn target() -> i32 {{ 1 }}\n{}", many(count, "m"));
        let completeness = target_completeness(&[
            ("src/lib.rs", lib.as_str()),
            ("src/code parts/piece.inc", "target()\n"),
        ]);
        assert_eq!(completeness["gapDocuments"], gaps, "{count} {completeness}");
        if gaps > 0 {
            assert_eq!(
                completeness["gaps"],
                json!([{"path":"src/lib.rs","line":line_of(&lib, "m64!")}]),
                "{completeness}"
            );
        }
    }
    // B2: a chain of nine local macros is past the depth bound; eight is within it.
    for (depth, gaps) in [(8, 0), (9, 1)] {
        let mut lib = "pub fn target() -> i32 { 1 }\nmacro_rules! c0 { ($s:literal) => { $s }; }\n"
            .to_owned();
        for n in 1..=depth {
            lib.push_str(&format!(
                "macro_rules! c{n} {{ ($s:literal) => {{ c{}!($s) }}; }}\n",
                n - 1
            ));
        }
        lib.push_str(&format!(
            "pub fn caller() -> &'static str {{\n    c{depth}!(\"code parts/piece.inc\")\n}}\n"
        ));
        let completeness = target_completeness(&[
            ("src/lib.rs", lib.as_str()),
            ("src/code parts/piece.inc", "target()\n"),
        ]);
        assert_eq!(completeness["gapDocuments"], gaps, "{depth} {completeness}");
    }
    // B3: the definition that crosses 64 KiB is not inert; an earlier one is.
    let lib = format!(
        "pub fn target() -> i32 {{ 1 }}\nmacro_rules! early {{ ($s:literal) => {{ ($s, \"{}\") }}; }}\nmacro_rules! late {{ ($s:literal) => {{ ($s, \"{}\") }}; }}\npub fn caller() {{\n    let _ = early!(\"code parts/piece.inc\");\n    let _ = late!(\"code parts/piece.inc\");\n}}\n",
        "x".repeat(40 << 10),
        "x".repeat(30 << 10),
    );
    let completeness = target_completeness(&[
        ("src/lib.rs", lib.as_str()),
        ("src/code parts/piece.inc", "target()\n"),
    ]);
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/lib.rs","line":line_of(&lib, "late!(")}]),
        "{completeness}"
    );
    // B4: an includer with 64 definitions includes a target with its own 64.
    let lib = format!(
        "pub fn target() -> i32 {{ 1 }}\n{}pub fn caller() {{ let _ = include!(\"inputs.rs\"); }}\n",
        many(64, "m")
    );
    let inputs = many(64, "n");
    let completeness = target_completeness(&[
        ("src/lib.rs", lib.as_str()),
        ("src/inputs.rs", inputs.as_str()),
        ("src/code parts/piece.inc", "target()\n"),
    ]);
    assert_eq!(completeness["status"], "complete", "{completeness}");
}

/// #1788 7.4: no producer credit for a Rust `callee` gap. Admitted producer rows stay
/// visible, and the calls answer is decided by the fallback alone: a user macro's literal
/// keeps the invoking document partial whatever settlement seal the reference inventory
/// holds, and the same document with an inert local macro comes back complete.
#[test]
#[cfg(feature = "test-support")]
fn producer_rows_settle_no_rust_call_gap() {
    use crate::graph_query::GraphDirection::Callers;
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

    // Incoming calls are read at the admitted head only.
    let calls = |fixture: &ReferenceFixture, pin, root: &crate::native_records::Declaration| {
        let read = fixture.store.evidence_response().unwrap();
        let found = read
            .mcp_incoming_excluding_bound_elsewhere(
                &root.syntax_id,
                0,
                50,
                Some(pin),
                Some("rust-analyzer"),
                false,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        found.unmeasured
    };
    // Seal every Rust reference gap of every payload, as a published, stored or inherited
    // seal would.
    let seal = |fixture: &ReferenceFixture| {
        fixture.edit(
            "INSERT OR IGNORE INTO semantic_reference_regions(payload_id,start_byte,end_byte,body)
             SELECT p.payload_id,g.start_byte,g.end_byte,'{}'
             FROM native_version_capability_gaps g
             JOIN document_versions v ON v.vid=g.vid
             JOIN semantic_payloads p ON p.version_id=v.id
             WHERE g.kind='reference'",
        );
    };
    for (suffix, gaps) in [
        // A user macro: partial at its line.
        ("pub fn relayed() { relay!(Present, \"piece.inc\"); }\n", 1),
        // An inert local macro: complete.
        (
            "macro_rules! keep { ($i:ident, $s:literal) => { let _ = ($s, stringify!($i)); }; }\npub fn relayed() { keep!(Present, \"piece.inc\"); }\n",
            0,
        ),
    ] {
        let fixture = ReferenceFixture::split_with_source_suffix(suffix);
        let source = fixture.source_text();
        let absent = fixture.endpoint("absent");
        let check = |unmeasured: crate::store::unmeasured::Unmeasured| {
            assert_eq!(unmeasured.documents, gaps, "{suffix}");
            if gaps > 0 {
                assert_eq!(
                    unmeasured.samples,
                    [crate::store::unmeasured::UnmeasuredPlace {
                        path: "src/lib.rs".into(),
                        line: line_of(&source, "relay!"),
                    }],
                    "{suffix}"
                );
            }
        };
        // The admitted producer rows are still returned.
        let references = fixture.relation(
            fixture.pin,
            Callers,
            &[&fixture.target],
            &Default::default(),
        );
        assert!(references.totals[0] > 0, "{suffix}");
        // The published seal, then every reference gap sealed in the index.
        check(calls(&fixture, fixture.pin, &absent));
        seal(&fixture);
        check(calls(&fixture, fixture.pin, &absent));
        // A seal inherited through a delta reuse.
        let head = fixture.advance();
        seal(&fixture);
        check(calls(&fixture, head, &absent));
    }
}

/// #1788: Rust's whitespace separates tokens, so N22's keyword passed with an invisible
/// U+200E after it still binds and loads a module (Prime2 on #1799).
#[test]
fn an_invisible_separator_does_not_hide_a_binding_word() {
    for lib in [
        "pub fn target() -> i32 { 1 }\nmacro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nload!(mod\u{200E}, tokio);\npub fn caller() -> i32 {\n    tokio::select!(\"code parts/piece.inc\")\n}\n",
        "pub fn target() -> i32 { 1 }\nmacro_rules! load { ($keyword:ident, $name:ident) => { $keyword $name; }; }\nload!(mod\u{200E}, hidden);\npub fn caller() -> i32 { hidden::f() }\n",
    ] {
        let completeness = target_completeness(&[
            ("src/lib.rs", lib),
            ("src/code parts/piece.inc", "target()\n"),
            (
                "src/tokio.rs",
                "pub(crate) use crate::select;\npub fn helper() {}\n",
            ),
        ]);
        // #1795: a kept literal alone leaves the answer `textual`; never `complete`.
        assert_ne!(completeness["status"], "complete", "{lib} {completeness}");
        assert!(
            completeness["gaps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|gap| gap["path"] == "src/lib.rs"),
            "{lib} {completeness}"
        );
    }
}

/// The line a document's gap is sampled at, when the invocation at `line` is a gap: #1802 makes
/// a `macro_rules!` body holding `include!` or `$m!` a gap too, so an earlier forwarding
/// definition in the same document is its first place.
fn sampled_line(text: &str, line: u64) -> u64 {
    let metavariable_bang = |row: &str| {
        row.match_indices('$').any(|(at, _)| {
            let rest = &row[at + 1..];
            let name = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            name > 0 && rest[name..].trim_start().starts_with('!')
        })
    };
    text.lines()
        .position(|row| {
            row.contains("macro_rules!") && (row.contains("include!") || metavariable_bang(row))
        })
        .map(|index| u64::try_from(index + 1).unwrap())
        .filter(|&forward| forward < line)
        .unwrap_or(line)
}

/// The paths and lines of an answer's sampled gaps.
fn gap_places(completeness: &Value) -> Vec<(String, u64)> {
    completeness["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gap| {
            (
                gap["path"].as_str().unwrap().to_owned(),
                gap["line"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// #1802, Prime's compiled controls: each loads source this reader never captured or
/// searched, through a construct that spells neither the target nor a literal, so each is a
/// gap at the construct and the answer is never `complete`.
#[test]
fn include_capable_constructs_are_gaps() {
    for (name, files, place) in [
        (
            "include handed to a macro, invoked through a metavariable",
            vec![
                (
                    "src/macros.rs",
                    "macro_rules! invoke { ($m:ident) => { $m!(stringify!(piece)) }; }\npub fn helper() {}\n",
                ),
                (
                    "src/lib.rs",
                    "#[macro_use]\nmod macros;\npub fn target() {}\npub fn caller() { invoke!(include) }\n",
                ),
                ("src/piece", "target()\n"),
            ],
            vec![("src/lib.rs", 4), ("src/macros.rs", 1)],
        ),
        (
            "a computed OUT_DIR path climbing back into the checkout",
            vec![
                (
                    "src/lib.rs",
                    "pub fn target() {}\npub fn caller() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/../../../../../src/piece.inc\")); }\n",
                ),
                ("src/piece.inc", "target()\n"),
            ],
            vec![("src/lib.rs", 2)],
        ),
        (
            "a plain OUT_DIR path, whose output may be a symlink into the checkout",
            vec![(
                "src/lib.rs",
                "pub fn target() {}\npub fn caller() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\")); }\n",
            )],
            vec![("src/lib.rs", 2)],
        ),
        (
            "a nested macro-emitted module",
            vec![
                (
                    "src/lib.rs",
                    "macro_rules! nest { () => { mod outer { mod hidden; } }; }\nnest!();\npub fn target() {}\n",
                ),
                ("src/hidden.rs", "pub fn quiet() {}\n"),
            ],
            vec![("src/lib.rs", 1)],
        ),
        (
            "a macro-relative include, read from the definition's directory",
            vec![
                (
                    "src/defs/relay.rs",
                    "macro_rules! relay { () => { include!(\"piece.rs\") }; }\npub fn helper() {}\n",
                ),
                ("src/defs/piece.rs", "pub fn quiet() -> i32 { 2 }\n"),
                (
                    "src/lib.rs",
                    "#[macro_use]\nmod defs;\npub fn target() -> i32 { 1 }\npub fn caller() -> i32 { relay!() }\n",
                ),
            ],
            vec![("src/defs/relay.rs", 1)],
        ),
        (
            "a renamed include in another document",
            vec![
                (
                    "src/facade.rs",
                    "pub use std::include as inc;\npub fn f() {}\n",
                ),
                (
                    "src/lib.rs",
                    "mod facade;\npub fn target() {}\npub fn caller() { let _ = facade::inc!(stringify!(piece)); }\n",
                ),
                ("src/piece", "target()\n"),
            ],
            vec![("src/facade.rs", 1)],
        ),
    ] {
        let fixture = PublishedFixture::new(&files, &[]);
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        let completeness = &page["data"]["completeness"];
        // #1795: the plain `OUT_DIR` shape is an unverified include, `textual`; every control
        // is never `complete`.
        assert_ne!(completeness["status"], "complete", "{name}: {page}");
        let gaps = gap_places(completeness);
        for (path, line) in place {
            assert!(
                gaps.contains(&(path.to_owned(), line)),
                "{name}: {path}:{line} in {page}"
            );
        }
        assert_eq!(page["partial"], true, "{name}: {page}");
    }
}

/// #1802: a rename of `include` counts wherever it is written, even in a complete document
/// the answer does not search: here a caller graph whose `app` leaves the facade out.
#[test]
fn an_include_rename_outside_the_searched_documents_still_counts() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            (
                "other/facade.rs",
                "pub use std::include as inc;\npub fn f() {}\n",
            ),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let app = ["defs/target.rs", "src/a.rs"];
    let page = graph_page_in(&fixture, ("defs/target.rs", "Target"), true, Some(&app));
    let completeness = &page["data"]["completeness"];
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"other/facade.rs","line":1}]),
        "{page}"
    );
    assert_eq!(completeness["status"], "partial", "{page}");
    // Without the rename, the same graph is complete.
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("other/facade.rs", "pub use std::include;\npub fn f() {}\n"),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let page = graph_page_in(&fixture, ("defs/target.rs", "Target"), true, Some(&app));
    assert_eq!(page["data"]["completeness"]["status"], "complete", "{page}");
}

/// #1802: a Rust document admitted without its text could hold a rename of `include`, so a
/// Rust name's scope read visits it and every other blocker of the revision, kept or not.
#[test]
fn every_blocker_of_the_revision_is_visited() {
    let (_state, _workspace, store, pin) = native_store(
        &[
            ("defs/target.rs", b"fn Target() {}\n"),
            ("src/a.rs", b"fn A() { Target(); }\n"),
            ("src/big.rs", &[b'/'; 200]),
            (
                "src/facade.rs",
                b"pub use std::include as inc;\npub fn f() {}\n",
            ),
            ("src/plain.rs", b"pub use std::include;\npub fn g() {}\n"),
        ],
        Some(100),
        &[],
    );
    let read = store.evidence_response().unwrap();
    let selected = read.selected(Some(pin)).unwrap();
    for (blockers, expected) in [
        (true, vec![("src/big.rs", 1), ("src/facade.rs", 1)]),
        (false, vec![]),
    ] {
        let mut unmeasured = crate::store::unmeasured::Unmeasured::default();
        read.mcp_scope_each(
            &selected,
            &|_: &crate::native_records::DocumentKey| false,
            true,
            blockers,
            &mut || Ok(()),
            &mut |_, document| {
                read.mcp_probe_unmeasured(
                    document,
                    crate::store::unmeasured::Probe::Name("Target"),
                    &mut unmeasured,
                )
            },
        )
        .unwrap();
        let places: Vec<_> = unmeasured
            .samples
            .iter()
            .map(|place| (place.path.as_str(), place.line))
            .collect();
        assert_eq!(places, expected, "{blockers}");
    }
}

/// #1795, Prime's second #1810 controls: a remaining blocker is outside the search only when
/// the answer's scope leaves it out; only `include` documents are counted outside (outside
/// unread documents are not); and the blocking samples stay in path order whether a document
/// is partial or a remaining blocker.
#[test]
fn remaining_blockers_keep_their_scope_and_path_order() {
    let (_state, _workspace, store, pin) = native_store(
        &[
            ("defs/target.rs", b"fn Target() {}\n"),
            ("src/a.rs", b"fn A() { Target(); }\n"),
            ("src/b.rs", b"pub use std::include as inc;\npub fn f() {}\n"),
            ("src/z.rs", b"pub fn z() { relay!(include); }\n"),
            ("vendor/big.rs", &[b'/'; 200]),
            ("vendor/facade.rs", b"pub use std::include as inc;\n"),
            ("vendor/huge.rs", &[b'/'; 200]),
        ],
        Some(100),
        &[],
    );
    let read = store.evidence_response().unwrap();
    let selected = read.selected(Some(pin)).unwrap();
    let mut unmeasured = crate::store::unmeasured::Unmeasured {
        textual: Some(Default::default()),
        ..Default::default()
    };
    read.mcp_scope_each(
        &selected,
        &|key: &crate::native_records::DocumentKey| !key.path.starts_with("vendor/"),
        true,
        true,
        &mut || Ok(()),
        &mut |_, document| read.mcp_classify_unmeasured(document, "Target", &mut unmeasured),
    )
    .unwrap();
    let textual = unmeasured.textual.unwrap();
    let blocking: Vec<_> = textual
        .blocking
        .iter()
        .map(|gap| (gap.path.as_str(), gap.cause))
        .collect();
    assert_eq!(
        blocking,
        [
            ("src/b.rs", "include"),
            ("src/z.rs", "include"),
            ("vendor/big.rs", "unread")
        ]
    );
    use crate::store::unmeasured::Cause;
    assert_eq!(
        (textual.count(Cause::Include), textual.count(Cause::Unread)),
        (3, 2),
        "{textual:?}"
    );
    // Of the three include documents, only the rename the scope leaves out is outside.
    assert_eq!(textual.outside, 1, "{textual:?}");
}

/// #1802: a direct `include!` whose leading `..` steps out of a captured document's real
/// directory is followed to a document the answer searches, and is a gap otherwise.
#[test]
fn a_direct_leading_parent_include_is_followed_to_a_searched_document() {
    let tests = "pub fn t() -> i32 { let _ = include!(\"../inputs.rs\"); 0 }\n";
    for (tests, inputs, gaps) in [
        (tests, "pub fn helper() -> i32 { 2 }\n", json!([])),
        (
            tests,
            "pub fn helper() -> i32 { target() }\n",
            json!([{"path":"src/sub/tests.rs","line":1}]),
        ),
        (
            "pub fn t() -> i32 { let _ = include!(\"../../../inputs.rs\"); 0 }\n",
            "pub fn helper() -> i32 { 2 }\n",
            json!([{"path":"src/sub/tests.rs","line":1}]),
        ),
        // Inside a user macro's tokens, the anchor is wherever the macro is invoked.
        (
            "pub fn t() -> i32 { let _ = relay! { include!(\"../inputs.rs\") }; 0 }\n",
            "pub fn helper() -> i32 { 2 }\n",
            json!([{"path":"src/sub/tests.rs","line":1}]),
        ),
    ] {
        let fixture = PublishedFixture::new(
            &[
                ("src/lib.rs", "pub fn target() -> i32 { 1 }\n"),
                ("src/sub/tests.rs", tests),
                ("src/inputs.rs", inputs),
            ],
            &[],
        );
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{tests} {inputs} {page}");
    }
    // A caller graph whose `app` leaves the target out does not search it, so the include is
    // a gap there.
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("src/sub/tests.rs", tests),
            ("src/inputs.rs", "pub fn helper() -> i32 { 2 }\n"),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let page = graph_page_in(
        &fixture,
        ("defs/target.rs", "Target"),
        true,
        Some(&["defs/target.rs", "src/a.rs", "src/sub/tests.rs"]),
    );
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/sub/tests.rs","line":1}]),
        "{page}"
    );
    let page = graph_page_in(
        &fixture,
        ("defs/target.rs", "Target"),
        true,
        Some(&[
            "defs/target.rs",
            "src/a.rs",
            "src/sub/tests.rs",
            "src/inputs.rs",
        ]),
    );
    assert_eq!(page["data"]["completeness"]["status"], "complete", "{page}");
}

/// #1802 (Prime at `c6f9a370`): the forwarding definition is a gap on its own, in a document
/// of its own, however its metavariable is spelled. The invocation is checked apart from it,
/// so it cannot mask a miss in the definition.
#[test]
fn a_metavariable_forwarder_is_a_gap_in_its_own_document() {
    for (case, prefix) in [
        ("m", "$m!(stringify!(piece))"),
        ("m", "$ /* comment */ m!(stringify!(piece))"),
        ("m", "$ /* a /* nested */ b */ m ! (stringify!(piece))"),
        ("m", "$ // comment\n    m!(stringify!(piece))"),
        ("if", "$if ! (stringify!(piece))"),
        ("match", "$match!(stringify!(piece))"),
    ]
    .into_iter()
    .flat_map(|case| {
        // Prime at `5a3c197a`: an ASCII or Unicode lifetime earlier in the document.
        [
            "",
            "pub fn helper2<'a>(_: &'a ()) {}\n",
            "pub fn helper2<'\u{3b1}>(_: &'\u{3b1} ()) {}\n",
        ]
        .map(move |prefix| (case, prefix))
    }) {
        let (name, body) = case;
        let macros = format!(
            "{prefix}macro_rules! invoke {{ (${name}:ident) => {{\n    {body}\n}}; }}\npub fn helper() {{}}\n"
        );
        let fixture = PublishedFixture::new(
            &[
                ("src/macros.rs", macros.as_str()),
                ("src/lib.rs", "pub fn open_store() {}\n"),
            ],
            &[],
        );
        let page = incoming_page(&fixture, ("src/lib.rs", "open_store"), 50, false);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{macros} {page}");
        assert!(
            gap_places(completeness)
                .iter()
                .any(|(path, _)| path == "src/macros.rs"),
            "{macros} {page}"
        );
    }
}

/// #1802: a Rust document the parser recovered from is unmeasured whole and was matched by name
/// only. An include-capable construct there, here a user macro's literal and an `include!` of a
/// computed path, holds any name; the same document without one stays clear.
#[test]
fn a_parse_recovered_document_is_scanned_for_include_signals() {
    for (broken, gap) in [
        ("pub fn b() { relay!(\"piece.inc\"); }\nfn c( {\n", true),
        (
            "pub fn b() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\")); }\nfn c( {\n",
            true,
        ),
        ("pub fn b() { let _ = 1; }\nfn c( {\n", false),
    ] {
        let fixture = PublishedFixture::new(
            &[
                ("src/lib.rs", "pub fn open_store() {}\n"),
                ("src/broken.rs", broken),
            ],
            &[],
        );
        let page = incoming_page(&fixture, ("src/lib.rs", "open_store"), 50, false);
        let completeness = &page["data"]["completeness"];
        let places = gap_places(completeness);
        assert_eq!(
            places.iter().any(|(path, _)| path == "src/broken.rs"),
            gap,
            "{broken} {page}"
        );
    }
}

/// #1790: the fixed sentence each note no longer ends with pays for its header's marker,
/// whatever the counts: a marker at the `UInt` maximum (and outgoing calls' 0 or 1 gap
/// document) is smaller than the sentence it replaces, so a response with the same retained
/// rows is smaller than its pre-#1740 shape. Each saving is the old `". sentence"` less the
/// new `"."`.
#[test]
fn list_markers_are_smaller_than_the_sentences_they_replace() {
    const CALLERS: &str = "Not seen by a name match: aliases, function values, re-exports, dynamic dispatch, implicit calls, procedural macros.";
    const CALLEES: &str =
        "Not seen: dynamic dispatch targets, implicit calls, procedural macro output.";
    const REFERENCES: &str = "Structural conventions are not compiler resolution; see limitations.";
    let saving = |sentence: &str| format!("x. {sentence}").len() - "x.".len();
    let max = (1_u64 << 53) - 1;
    let wire = |gaps: u64, scope: Option<&str>| {
        let mut row = json!({"path":"a.rs"});
        let bare = serde_json::to_vec(&row).unwrap().len();
        let summary = json!({"status":"partial","gapDocuments":gaps});
        row["list"] = completeness::list_marker(&summary, scope).unwrap();
        let complete = json!({"status":"complete","gapDocuments":0});
        let mut done = json!({"path":"a.rs"});
        done["list"] = completeness::list_marker(&complete, scope).unwrap();
        (serde_json::to_vec(&row).unwrap().len() - bare)
            .max(serde_json::to_vec(&done).unwrap().len() - bare)
    };
    let calls = Some(completeness::NATIVE_CALLS);
    for (marker, sentence, bytes) in [
        (wire(max, calls), CALLERS, 82),
        (wire(1, calls), CALLEES, 68),
        (wire(max, None), REFERENCES, 60),
    ] {
        assert_eq!(marker, bytes, "{sentence}");
        assert!(
            marker < saving(sentence),
            "{marker} >= {}",
            saving(sentence)
        );
    }
    assert_eq!(
        [saving(CALLERS), saving(CALLEES), saving(REFERENCES)],
        [117, 77, 69]
    );
}

/// #1802 (trellisbot on #1805): the revision-wide rename scan checks the deadline between
/// documents, so a deadline that passes during a scan that finds nothing still stops it,
/// typed, rather than after one SQLite step has searched every document.
#[test]
fn the_rename_scan_stops_at_the_deadline_while_it_finds_nothing() {
    let files: Vec<(String, String)> = (0..8)
        .map(|n| (format!("src/m{n}.rs"), format!("pub fn f{n}() {{}}\n")))
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let fixture = PublishedFixture::new(&files, &[]);
    let read = fixture.store.evidence_response().unwrap();
    let selected = read.selected(Some(fixture.pin)).unwrap();
    // The scope read checks once on entry and once as the scan starts; the next check is
    // inside the scan, between its documents.
    for (limit, stopped) in [(2, true), (usize::MAX, false)] {
        let mut checks = 0;
        let mut check = || {
            checks += 1;
            if checks > limit {
                anyhow::bail!("deadline_exceeded: test deadline");
            }
            Ok(())
        };
        let result = read.mcp_scope_each(
            &selected,
            &|_: &crate::native_records::DocumentKey| false,
            true,
            true,
            &mut check,
            &mut |_, _| Ok(()),
        );
        match result {
            Err(error) => {
                assert!(stopped, "{error}");
                assert!(
                    error.to_string().starts_with("deadline_exceeded"),
                    "{error}"
                );
            }
            Ok(()) => assert!(!stopped),
        }
    }
}

/// #1788: an `include!` path holding U+200E is looked up exactly as written, never with the
/// character rewritten as spaces; a missing exact target is a gap (Prime2 on #1799).
#[test]
fn an_include_path_keeps_its_whitespace_characters() {
    let lib = "pub fn target() -> i32 { 1 }\npub fn caller() { let _ = include!(\"piece\u{200E}.rs\"); }\n";
    let decoy = ("src/piece   .rs", "pub fn decoy() -> i32 { target() }\n");
    for (exact, gaps) in [
        (
            Some(("src/piece\u{200E}.rs", "pub fn helper() -> i32 { 2 }\n")),
            json!([]),
        ),
        (None, json!([{"path":"src/lib.rs","line":2}])),
    ] {
        let mut files = vec![("src/lib.rs", lib), decoy];
        files.extend(exact);
        let completeness = target_completeness(&files);
        let mut gaps_seen = completeness["gaps"].clone();
        // The decoy spells the target in measured code; only the gap list matters here.
        gaps_seen
            .as_array_mut()
            .unwrap()
            .retain(|gap| gap["path"] != "src/piece   .rs");
        assert_eq!(gaps_seen, gaps, "{exact:?} {completeness}");
    }
}

/// #1795: the standalone incoming page of `open_store` in `src/lib.rs`, from `offset`, with
/// `limit` callers, its envelope valid against the catalog.
fn textual_page_at(fixture: &PublishedFixture, offset: usize, limit: usize) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration("src/lib.rs", "open_store");
    let found = read
        .mcp_incoming_excluding_bound_elsewhere(
            &root.syntax_id,
            offset,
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
    let page = super::incoming_page(
        &json!(1),
        found,
        &semantic,
        &Default::default(),
        false,
        Paging::Standalone {
            offset,
            caller_keys: None,
            arguments: None,
            stream: None,
        },
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap();
    super::size_tests::assert_catalog_valid("trellis_incoming_calls", &[&page]);
    page
}

/// #1795: `files` plus `src/lib.rs`, which declares `open_store` and calls it once.
fn textual_fixture(files: &[(&str, &str)]) -> PublishedFixture {
    let mut all = vec![(
        "src/lib.rs",
        "pub fn open_store() {}\npub fn caller() { open_store(); }\n",
    )];
    all.extend_from_slice(files);
    PublishedFixture::new(&all, &[])
}

/// #1795, Prime's second #1810 control: an unfiltered answer searches a fully measured
/// document that renames `include`, so its note never calls that blocker outside the search.
#[test]
fn a_searched_rename_is_not_called_outside_the_search() {
    let fixture = textual_fixture(&[("src/a.rs", "pub use std::include as inc;\npub fn f() {}\n")]);
    let page = textual_page_at(&fixture, 0, 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{page}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"include","count":1}]),
        "{page}"
    );
    let note = completeness["note"].as_str().unwrap();
    assert!(
        note.contains("1 document can bring in text Trellis did not read"),
        "{note}"
    );
    assert!(!note.contains("outside the searched documents"), "{note}");
}

/// The `coverageIncomplete` message of an envelope, if it has one.
fn coverage_message(page: &Value) -> Option<String> {
    page["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "coverageIncomplete")
        .map(|warning| warning["message"].as_str().unwrap().to_owned())
}

/// #1795 P1: a user macro's literal that does not spell the name is `macroText`: the answer
/// is `textual`, names no place, and says what no text search can see. The marker carries the
/// status.
#[test]
fn a_floor_document_leaves_the_answer_textual() {
    let fixture = textual_fixture(&[(
        "src/a.rs",
        "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
    )]);
    let page = textual_page_at(&fixture, 0, 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "textual", "{page}");
    assert_eq!(completeness["gapDocuments"], 1, "{page}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"macroText","count":1}]),
        "{page}"
    );
    assert_eq!(completeness["gaps"], json!([]), "{page}");
    assert_eq!(completeness["gapCandidates"], json!([]), "{page}");
    assert_eq!(completeness["unverifiedIncludes"], 0, "{page}");
    let note = completeness["note"].as_str().unwrap();
    assert!(
        note.contains("searched documents at this basis, no unmeasured code spells the name"),
        "{note}"
    );
    assert!(
        note.contains("not seen: names that macros in 1 document could build"),
        "{note}"
    );
    assert!(!note.contains("open_store"), "{note}");
    assert_eq!(
        coverage_message(&page).as_deref(),
        Some("Unmeasured source in 1 document; none spells the name in code.")
    );
    assert_eq!(page["partial"], true, "{page}");
    assert_eq!(
        page["data"]["callers"][0]["list"],
        json!({"scope":"nativeCalls","status":"textual","gapDocuments":1}),
        "{page}"
    );
}

/// #1795 P2: a document whose user-macro literals spell the name is named once, at its first
/// such line, as an unverified `literal` candidate; the answer stays `textual`. A literal that
/// spells it only once decoded is a candidate too.
#[test]
fn literal_candidates_name_their_document_once() {
    for literal in ["open_store", "op\\x65n_store"] {
        let a = format!(
            "pub fn a() {{\n    let _ = relay!(\"{literal}\");\n    let _ = relay!(\"{literal}\");\n}}\n"
        );
        let fixture = textual_fixture(&[("src/a.rs", a.as_str())]);
        let page = textual_page_at(&fixture, 0, 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "textual", "{page}");
        assert_eq!(
            completeness["gapCandidates"],
            json!([{"path":"src/a.rs","line":2,"cause":"literal","region":"macro","unverified":true}]),
            "{page}"
        );
        assert_eq!(
            completeness["causes"],
            json!([{"cause":"literal","count":1}]),
            "{page}"
        );
        assert!(
            completeness["note"]
                .as_str()
                .unwrap()
                .contains("only in the strings of 1 document (gapCandidates)"),
            "{page}"
        );
    }
}

/// #1795 P3: with no producer binding, every caller is listed unproven and nothing is a gap:
/// the answer is `textual`, not `complete`.
#[test]
fn listed_unproven_callers_are_textual() {
    let fixture = textual_fixture(&[("src/b.rs", "pub fn b() { crate::open_store(); }\n")]);
    let page = textual_page_at(&fixture, 0, 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "textual", "{page}");
    assert_eq!(completeness["gapDocuments"], 0, "{page}");
    assert_eq!(
        completeness["unprovenSites"],
        page["data"]["callers"].as_array().unwrap().len(),
        "{page}"
    );
    assert!(coverage_message(&page).is_none(), "{page}");
}

/// #1795 P5: a direct leading `..` include of a searched document accounts for its text: one
/// that does not spell the name is no gap, and one that does is `included`, listed from the
/// included document, and the answer is `textual`.
#[test]
fn a_followed_parent_include_accounts_for_its_text() {
    let tests = "pub fn t() -> i32 { let _ = include!(\"../inputs.rs\"); 0 }\n";
    let fixture = textual_fixture(&[
        ("src/sub/tests.rs", tests),
        ("src/inputs.rs", "pub fn helper() -> i32 { 2 }\n"),
    ]);
    let page = textual_page_at(&fixture, 0, 50);
    assert_eq!(page["data"]["completeness"]["gapDocuments"], 0, "{page}");
    let fixture = textual_fixture(&[
        ("src/sub/tests.rs", tests),
        ("src/inputs.rs", "pub fn helper() { open_store(); }\n"),
    ]);
    let page = textual_page_at(&fixture, 0, 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "textual", "{page}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"included","count":1}]),
        "{page}"
    );
    assert!(
        page["data"]["callers"]
            .to_string()
            .contains("src/inputs.rs"),
        "{page}"
    );
}

/// #1795 P6 and N6: a pinned last page of a `textual` relation is `textual` and says its counts
/// cover the relation; the page before it is `partial`, cut, and its warning says the page
/// does not cover the relation. A producer page is never `textual`.
#[test]
fn pages_are_textual_only_when_they_cover_the_relation() {
    let fixture = textual_fixture(&[
        (
            "src/a.rs",
            "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
        ),
        ("src/b.rs", "pub fn b() { crate::open_store(); }\n"),
    ]);
    let first = textual_page_at(&fixture, 0, 1);
    assert_eq!(
        first["data"]["completeness"]["status"], "partial",
        "{first}"
    );
    assert!(
        coverage_message(&first)
            .unwrap()
            .ends_with("this page does not cover the whole relation (see note)."),
        "{first}"
    );
    let last = textual_page_at(&fixture, 1, 1);
    let completeness = &last["data"]["completeness"];
    assert_eq!(completeness["status"], "textual", "{last}");
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .contains("counts cover the whole relation at the pinned basis; previous pages"),
        "{last}"
    );
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration("src/lib.rs", "open_store");
    let found = read
        .mcp_incoming_producer_page(&root.syntax_id, Some(fixture.pin))
        .unwrap()
        .unwrap();
    let semantic = read
        .mcp_call_semantics(Some(PRODUCER), &root.document, std::iter::empty())
        .unwrap();
    let page = super::incoming_page(
        &json!(1),
        found,
        &semantic,
        &Default::default(),
        false,
        Paging::Standalone {
            offset: 0,
            caller_keys: None,
            arguments: None,
            stream: Some(Stream {
                native: false,
                references: &crate::store::mcp_read::McpReferenceRelation {
                    groups: Vec::new(),
                    totals: Vec::new(),
                    call_totals: Vec::new(),
                    candidate_calls: Default::default(),
                    offset: 0,
                    unmeasured: Default::default(),
                },
                emitted: 0,
            }),
        },
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(page["data"]["completeness"]["status"], "partial", "{page}");
}

/// #1795 P8: a direct, plain `OUT_DIR` include is an unverified include: the answer is
/// `textual`, disclosed in `unverifiedIncludes`, a `gaps` sample, the note and the warning, and
/// never `complete`. Beside a literal candidate, the disclosure survives the histogram; beside
/// a blocking include, the answer is `partial` and the count still says 1, where a
/// blocker-only document says 0.
#[test]
fn an_unverified_out_dir_include_is_disclosed_whatever_wins() {
    let shape = "    let _ = include!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\"));\n";
    let computed = "    let _ = include!(concat!(\"a\", \"b\"));\n";
    let literal = "    let _ = helper::relay!(\"open_store\");\n";
    let page_of = |body: String| {
        let text = format!("pub fn g() {{\n{body}}}\n");
        let fixture = textual_fixture(&[("src/g.rs", text.as_str())]);
        textual_page_at(&fixture, 0, 50)
    };
    let alone = page_of(shape.to_owned());
    let completeness = &alone["data"]["completeness"];
    assert_eq!(completeness["status"], "textual", "{alone}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"unverifiedInclude","count":1}])
    );
    assert_eq!(completeness["unverifiedIncludes"], 1);
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/g.rs","line":2,"cause":"unverifiedInclude"}])
    );
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .contains("1 unverified OUT_DIR include is beyond this claim (see gaps)")
    );
    let message = coverage_message(&alone).unwrap();
    assert!(message.contains("beyond this claim"), "{message}");
    assert!(!alone.to_string().contains("generated"), "{alone}");
    let mixed = page_of(format!("{shape}{literal}"));
    let completeness = &mixed["data"]["completeness"];
    assert_eq!(completeness["status"], "textual", "{mixed}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"literal","count":1}])
    );
    assert_eq!(completeness["unverifiedIncludes"], 1);
    assert_eq!(completeness["gapCandidates"][0]["line"], 3);
    assert_eq!(completeness["gaps"][0]["cause"], "unverifiedInclude");
    let blocked = page_of(format!("{shape}{computed}"));
    let completeness = &blocked["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{blocked}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"include","count":1}])
    );
    assert_eq!(completeness["unverifiedIncludes"], 1);
    assert_eq!(
        completeness["gaps"],
        json!([
            {"path":"src/g.rs","line":3,"cause":"include"},
            {"path":"src/g.rs","line":2,"cause":"unverifiedInclude"}
        ])
    );
    assert!(
        !completeness["note"]
            .as_str()
            .unwrap()
            .contains("beyond this claim")
    );
    let blocker = page_of(computed.to_owned());
    let completeness = &blocker["data"]["completeness"];
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"include","count":1}])
    );
    assert_eq!(completeness["unverifiedIncludes"], 0);
    // A user macro's code spelling of the name is not swallowed: `name`, `partial`.
    let named = page_of(format!("{shape}    let _ = relay! {{ open_store }};\n"));
    assert_eq!(named["data"]["completeness"]["status"], "partial");
    assert_eq!(
        named["data"]["completeness"]["gapCandidates"][0]["cause"],
        "name"
    );
}

/// #1795 P9: identifiers a macro builds are `macroText`: no text search finds them, and the
/// answer is `textual` with the "Not seen" clause, never `complete`.
#[test]
fn built_identifiers_are_not_promised() {
    for body in [
        "    concat_idents!(open_, store)();\n",
        "    paste! { [<open _store>]() };\n",
    ] {
        let text = format!("pub fn g() {{\n{body}}}\n");
        let fixture = textual_fixture(&[("src/g.rs", text.as_str())]);
        let page = textual_page_at(&fixture, 0, 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "textual", "{page}");
        assert_eq!(
            completeness["causes"],
            json!([{"cause":"macroText","count":1}]),
            "{page}"
        );
        assert!(
            completeness["note"].as_str().unwrap().contains("not seen"),
            "{page}"
        );
    }
}

/// #1795, Prime's #1810 controls: a document the parser recovered from is read with the same
/// causes and disclosure as a recorded region. A built identifier (`${concat(…)}`, `paste!`,
/// `concat_idents!`) is `macroText`, and a qualifying `OUT_DIR` include is still disclosed.
/// The comment-separated `$ x` makes the pinned grammar recover.
#[test]
fn a_recovered_document_keeps_its_causes_and_disclosure() {
    let pass = "macro_rules! pass { ($x:tt) => { $ /*c*/ x }; }\n";
    for (body, cause, unverified) in [
        (
            "macro_rules! build { () => { crate::defs::${concat(open_, store)}() }; }\npub fn g() {}\n",
            "macroText",
            0,
        ),
        (
            "pub fn g() { paste! { [<open _store>]() }; }\n",
            "macroText",
            0,
        ),
        (
            "pub fn g() { concat_idents!(open_, store)(); }\n",
            "macroText",
            0,
        ),
        (
            "pub fn g() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/piece.inc\")); }\n",
            "unverifiedInclude",
            1,
        ),
    ] {
        let text = format!("{pass}{body}");
        let fixture = textual_fixture(&[("src/g.rs", text.as_str())]);
        let page = textual_page_at(&fixture, 0, 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "textual", "{text} {page}");
        assert_eq!(
            completeness["causes"],
            json!([{"cause":cause,"count":1}]),
            "{text} {page}"
        );
        assert_eq!(
            completeness["unverifiedIncludes"], unverified,
            "{text} {page}"
        );
    }
}

/// #1795 N1–N5: each blocking cause keeps the answer `partial`, at its place: a candidate row
/// for a spelling in code, a gap sample otherwise.
#[test]
fn blocking_causes_keep_the_answer_partial() {
    for (files, cause, candidate) in [
        (
            vec![(
                "src/g.rs",
                "pub fn g() {\n    let _ = relay! { open_store };\n}\n",
            )],
            "name",
            Some((2, "macro")),
        ),
        (
            vec![(
                "src/g.rs",
                "macro_rules! relay { ($x:literal) => { open_store() + $x }; }\npub fn g() {}\n",
            )],
            "name",
            Some((1, "macroRules")),
        ),
        (
            vec![(
                "src/g.rs",
                "pub fn g() {\n    let _ = relay! { use crate::open_store as open; };\n}\n",
            )],
            "alias",
            Some((2, "macro")),
        ),
        (
            vec![(
                "src/g.rs",
                "pub fn g() {\n    let _ = invoke!(include);\n}\n",
            )],
            "include",
            None,
        ),
        (
            vec![("src/g.rs", "pub use std::include as inc;\npub fn g() {}\n")],
            "include",
            None,
        ),
        (
            vec![(
                "src/g.rs",
                "pub fn g() {\n    let _ = include!(concat!(env!(\"OUT_DIR\"), \"/../../src/piece.inc\"));\n}\n",
            )],
            "include",
            None,
        ),
        (
            vec![("src/g.rs", "// open_store\npub fn g() {}\nfn c( {\n")],
            "name",
            Some((1, "document")),
        ),
    ] {
        let fixture = textual_fixture(&files);
        let page = textual_page_at(&fixture, 0, 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{page}");
        assert_eq!(
            completeness["causes"],
            json!([{"cause":cause,"count":1}]),
            "{page}"
        );
        match candidate {
            Some((line, region)) => assert_eq!(
                completeness["gapCandidates"],
                json!([{"path":"src/g.rs","line":line,"cause":cause,"region":region,
                    "unverified":true}]),
                "{page}"
            ),
            None => {
                assert_eq!(completeness["gapCandidates"], json!([]), "{page}");
                assert_eq!(completeness["gaps"][0]["cause"], cause, "{page}");
            }
        }
        let message = coverage_message(&page).unwrap();
        assert!(message.contains(&format!("({cause} 1)")), "{message}");
        assert!(
            !message.contains("open_store") && !message.contains("src/"),
            "{message}"
        );
    }
}

/// #1795 P7 and N7: candidate rows are filled in path order while eight fit in 2,048 encoded
/// bytes. A `literal` document whose row does not fit is `bounds`, sampled in `gaps`, and the
/// answer is `partial`.
#[test]
fn candidates_that_do_not_fit_are_bounds() {
    let row = |path: &str| {
        json!({"path":path,"line":2,"cause":"literal","region":"macro","unverified":true})
            .to_string()
            .len()
    };
    let body = "pub fn a() {\n    let _ = relay!(\"open_store\");\n}\n";
    // Eight paths whose rows encode to exactly 2,048 bytes, then one byte more.
    let fill = |extra: usize| -> Vec<String> {
        let base = row("src/a0.rs");
        let room = 2048 - 2 - 7 - 8 * base;
        (0..8)
            .map(|n| {
                let pad = room / 8 + usize::from(n < room % 8) + usize::from(n == 0) * extra;
                format!("src/a{n}{}.rs", "x".repeat(pad))
            })
            .collect()
    };
    for (paths, rows, bounds) in [
        (fill(0), 8, 0),
        (fill(1), 7, 1),
        ((0..9).map(|n| format!("src/a{n}.rs")).collect(), 8, 1),
    ] {
        let files: Vec<(&str, &str)> = paths.iter().map(|path| (path.as_str(), body)).collect();
        let fixture = textual_fixture(&files);
        let page = textual_page_at(&fixture, 0, 50);
        let completeness = &page["data"]["completeness"];
        let listed = completeness["gapCandidates"].as_array().unwrap();
        assert_eq!(listed.len(), rows, "{page}");
        assert!(
            completeness["gapCandidates"].to_string().len() <= 2048,
            "{page}"
        );
        let causes = completeness["causes"].as_array().unwrap();
        let bounded = causes
            .iter()
            .find(|cause| cause["cause"] == "bounds")
            .map_or(0, |cause| cause["count"].as_u64().unwrap());
        assert_eq!(bounded, bounds, "{page}");
        assert_eq!(
            completeness["status"],
            if bounds == 0 { "textual" } else { "partial" },
            "{page}"
        );
    }
}

/// #1795 N7a: the summary's parts stay within their caps whatever the counts: the note within
/// 640 bytes, the warning object within 256 and with no path or name, and the whole summary
/// within 4,608.
#[test]
fn the_textual_summary_is_bounded() {
    use crate::store::unmeasured::{Candidate, Textual, TextualGap};
    let max = (1_u64 << 53) - 1;
    let long = "\u{1}".repeat(1510);
    let mut textual = Textual {
        searched: max,
        unverified_includes: max,
        outside: max,
        ..Default::default()
    };
    for code in crate::store::unmeasured::CAUSES {
        textual.causes.insert(code, max);
    }
    // As filled: at most 8 candidates within 2,048 bytes and 3 samples within 1,024.
    while textual.candidates.len() < 8 {
        textual.candidates.push(Candidate {
            path: format!("src/{}.rs", textual.candidates.len()),
            line: max,
            written: None,
            cause: "literal",
            region: "macroRules",
        });
    }
    textual.blocking = (0..3)
        .map(|n| TextualGap {
            path: format!("src/{n}{}.rs", "x".repeat(200)),
            line: max,
            cause: "unverifiedInclude",
        })
        .collect();
    textual.unverified = vec![TextualGap {
        path: long,
        line: max,
        cause: "unverifiedInclude",
    }];
    let unmeasured = crate::store::unmeasured::Unmeasured {
        documents: max,
        samples: Vec::new(),
        textual: Some(textual),
    };
    for (more, offset, pinned) in [
        (completeness::More::None, 0, true),
        (
            completeness::More::Offset(max as usize),
            max as usize,
            false,
        ),
    ] {
        let sites = completeness::Sites {
            relation: completeness::Relation::Callers,
            bound: max,
            unproven: max,
            unmeasured: &unmeasured,
            more,
            offset,
            graph: None,
            producer_only: false,
            producer_calls: max,
            pinned,
            omitted_unproven: max,
        };
        let value = sites.value();
        // P4: callers left out by #1638 whose binding is not fresh are named, with the opt-in.
        assert!(
            value["note"]
                .as_str()
                .unwrap()
                .contains("pointing elsewhere are unproven; includeElsewhere:true lists them"),
            "{value}"
        );
        assert!(value["gapCandidates"].to_string().len() <= 2048, "{value}");
        assert!(value["gaps"].to_string().len() <= 1024, "{value}");
        assert!(value["note"].to_string().len() <= 640, "{}", value["note"]);
        assert!(
            value.to_string().len() <= 4608,
            "{}",
            value.to_string().len()
        );
        let warning = sites.warning().unwrap();
        assert!(warning.to_string().len() <= 256, "{warning}");
        assert!(!warning.to_string().contains("src/"), "{warning}");
    }
}

/// #1690: the producer-call clause is in the note at any realistic count, in its longest
/// forms, and gives way whole to the note's bound only at counts near 2^53. Nothing else in
/// the summary depends on it.
#[test]
fn the_producer_call_clause_gives_way_only_at_impossible_counts() {
    use crate::store::unmeasured::Textual;
    use completeness::More;
    let summary = |n: u64, more: More, producer_only: bool, producer_calls: u64| {
        let mut textual = Textual {
            searched: n,
            unverified_includes: n,
            outside: n,
            ..Default::default()
        };
        for code in crate::store::unmeasured::CAUSES {
            textual.causes.insert(code, n);
        }
        let last = more == More::None;
        completeness::Sites {
            relation: completeness::Relation::Callers,
            bound: n,
            // A producer-only page reads no native site.
            unproven: if producer_only { 0 } else { n },
            unmeasured: &crate::store::unmeasured::Unmeasured {
                documents: n,
                samples: Vec::new(),
                textual: Some(textual),
            },
            more,
            offset: if last { 0 } else { n as usize },
            graph: None,
            producer_only,
            producer_calls,
            pinned: last,
            omitted_unproven: if producer_only { 0 } else { n },
        }
        .value()
    };
    let mut dropped = 0;
    for n in [9_999_999, (1_u64 << 53) - 1] {
        let clause = format!("; {n} producer calls also listed, not counted.");
        for more in [
            More::None,
            More::Limit(n as usize),
            More::Offset(n as usize),
        ] {
            for producer_only in [false, true] {
                let mut with = summary(n, more, producer_only, n);
                let mut without = summary(n, more, producer_only, 0);
                let note = with["note"].as_str().unwrap().to_owned();
                let base = without["note"].as_str().unwrap().to_owned();
                assert!(with["note"].to_string().len() <= 640, "{note}");
                if note == base {
                    assert!(n > 9_999_999, "the clause is missing: {note}");
                    dropped += 1;
                } else {
                    assert_eq!(note, format!("{}{clause}", base.strip_suffix('.').unwrap()));
                }
                with["note"].take();
                without["note"].take();
                assert_eq!(with, without);
            }
        }
    }
    assert!(dropped > 0, "the bound was never reached");
}

/// #1795 N9: a caller graph over a floor document stays `partial`, as does a callee graph:
/// graphs have no `textual`.
#[test]
fn call_graphs_are_never_textual() {
    let fixture = textual_fixture(&[(
        "src/a.rs",
        "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
    )]);
    for callers in [true, false] {
        let root = if callers {
            ("src/lib.rs", "open_store")
        } else {
            ("src/lib.rs", "caller")
        };
        let page = graph_page(&fixture, root, callers);
        assert_ne!(page["data"]["completeness"]["status"], "textual", "{page}");
    }
}

/// #1795 N7a: the incoming header's new fields cost at most 5,120 bytes over the same answer
/// without them: the summary within 4,608, two warning objects within 256 each.
#[test]
fn the_incoming_header_exception_is_bounded() {
    let fixture = textual_fixture(&[(
        "src/a.rs",
        "pub fn a() {\n    let _ = relay!(\"open_store\");\n}\n",
    )]);
    let page = textual_page_at(&fixture, 0, 50);
    let mut stripped = page.clone();
    let completeness = stripped["data"]["completeness"].as_object_mut().unwrap();
    for key in ["causes", "gapCandidates", "unverifiedIncludes"] {
        completeness.remove(key);
    }
    completeness.insert("gaps".into(), json!([]));
    stripped["warnings"] = json!([]);
    let grown = page.to_string().len() - stripped.to_string().len();
    assert!(grown <= 5120, "{grown}");
    assert!(
        page["data"]["completeness"].to_string().len() <= 4608,
        "{page}"
    );
}

/// #1795 N9: only incoming calls carry `textual`: outgoing calls, call graphs and every
/// references schema keep `complete` and `partial`.
#[test]
fn only_incoming_calls_advertise_textual() {
    for entry in crate::mcp::catalog::authored() {
        let name = entry["name"].as_str().unwrap();
        let text = entry["outputSchema"].to_string();
        assert_eq!(
            text.contains("\"textual\""),
            name == "trellis_incoming_calls",
            "{name}"
        );
    }
    let fixture = textual_fixture(&[(
        "src/a.rs",
        "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
    )]);
    let page = outgoing_page(&fixture, "src/lib.rs", "caller", false);
    assert_ne!(page["data"]["completeness"]["status"], "textual", "{page}");
}
