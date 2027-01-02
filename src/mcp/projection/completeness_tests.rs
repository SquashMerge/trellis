//! #1674: completeness per answer, over a real native publication with fresh bindings.
//! Rust token trees of macros outside the allowlist are opaque gaps, so most fixture
//! documents are `partial` the way 693 of this repository's 740 Rust documents are.
use super::test_support::outgoing;
use super::*;
use crate::store::mcp_read::explore_semantic_tests::{PRODUCER, PublishedFixture};

/// The first section page, of at most `limit` callers, of the incoming relation of `root` over
/// the documents `searched`, or all of them.
fn section_page(
    read: &crate::store::EvidenceResponse,
    root: &crate::native_records::Declaration,
    pin: crate::model::IndexPin,
    producer: Option<&str>,
    searched: Option<&[&str]>,
    (offset, limit): (usize, usize),
) -> (Value, crate::store::unmeasured::Unmeasured) {
    let searched = searched.map(|paths| {
        let key = |path: &&str| {
            let mut key = (*root.document).clone();
            key.path = (*path).to_owned();
            key
        };
        paths.iter().map(key).collect()
    });
    let mut facts = read
        .mcp_native_incoming(
            &root.syntax_id,
            Some(pin),
            producer,
            searched.as_ref(),
            &mut || Ok(()),
        )
        .unwrap()
        .unwrap();
    let semantic = read
        .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
        .unwrap();
    let calls = facts.relation.calls.len();
    let end = calls.min(offset + limit);
    let page = native::incoming_rows(
        &facts.relation,
        &semantic,
        &Default::default(),
        native::RetainedRows {
            range: offset..end,
            producer_calls: 0,
            section: Some((
                completeness::SectionPage {
                    offset,
                    next: (end < calls).then_some(end),
                    pinned: true,
                    observed: false,
                    no_file: false,
                },
                tally_callers(&facts.relation, &semantic),
            )),
        },
    )
    .unwrap();
    let mut answer = page.labels;
    answer["data"] = page.data;
    (answer, facts.relation.unmeasured)
}

fn incoming_page(fixture: &PublishedFixture, root: (&str, &str), limit: usize) -> Value {
    incoming_page_in(fixture, root, limit, None)
}

fn incoming_page_in(
    fixture: &PublishedFixture,
    root: (&str, &str),
    limit: usize,
    searched: Option<&[&str]>,
) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(root.0, root.1);
    let (mut page, unmeasured) = section_page(
        &read,
        root,
        fixture.pin,
        Some(PRODUCER),
        searched,
        (0, limit),
    );
    // #1795: `gaps` now samples only the blocking documents without a candidate row. These
    // #1674, #1738 and #1788 regressions check which documents could hold a site, and where
    // first, so they read each gap document's first place (#1674's sample) instead; the
    // #1795 tests read the summary as emitted (`textual_page_at`).
    page["data"]["completeness"]["gaps"] = first_places(&unmeasured);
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

fn outgoing_page(fixture: &PublishedFixture, path: &str, name: &str) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration(path, name);
    let deadline = std::time::Instant::now() + crate::testing::HANG_BACKSTOP;
    let found = read
        .mcp_native_outgoing(
            &root.syntax_id,
            Some(fixture.pin),
            None,
            &std::time::Instant::now,
            deadline,
            &mut || Ok(()),
        )
        .unwrap()
        .unwrap();
    let semantic = read
        .mcp_native_call_semantics(
            Some(PRODUCER),
            &root.document,
            found.calls.iter().map(|call| &call.selected.call),
            std::iter::once(&*root.document),
            &mut || Ok(()),
        )
        .unwrap();
    outgoing(&found, &semantic, &Default::default()).unwrap()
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
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50);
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
            .starts_with("All 2 retained native name matches are bound here;")
    );
    assert_eq!(page["partial"], false, "{page}");
    assert!(!codes(&page).contains(&"coverageIncomplete"), "{page}");
    assert!(serde_json::to_vec(completeness).unwrap().len() < 512);
}

/// A macro token tree that spells the name could hide a call: the answer is partial, names
/// the place, and gives `unprovenMentions` as its only reason, without a warning of it.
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
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "gaps", "{page}");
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
    assert_eq!(
        completeness["reasons"],
        json!(["unprovenMentions"]),
        "{page}"
    );
    assert_eq!(completeness["unprovenMentions"], 1, "{page}");
    assert!(!codes(&page).contains(&"coverageIncomplete"), "{page}");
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
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "gaps", "{page}");
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"src/broken.rs","line":1}]),
        "{page}"
    );
    assert_eq!(page["partial"], true, "{page}");
}

/// JavaScript decodes `\u` escapes in identifiers, so a parse-recovered document holding one
/// could spell the name; one with neither the name nor such an escape cannot (#2080). There is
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
    let (page, _) = section_page(&read, &root, pin, None, None, (0, 50));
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
    assert_eq!(completeness["status"], "gaps", "{page}");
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
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 1);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "listed", "{page}");
    assert_eq!(completeness["truncated"], true, "{page}");
    // A page counts its whole relation (#1972).
    assert_eq!(completeness["boundSites"], 2, "{page}");
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .ends_with("more rows: page with offset 1."),
        "{page}"
    );
    assert_eq!(page["partial"], true, "{page}");
    let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["truncated"], false, "{page}");
    assert_eq!(completeness["boundSites"], 2, "{page}");
    assert_eq!(completeness["unprovenSites"], 1, "{page}");
    // #1795: every site is listed and there is no gap, so it isn't `gaps`.
    assert_eq!(completeness["reasons"], json!(["unprovenSites"]), "{page}");
    assert_eq!(completeness["status"], "listed", "{page}");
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
    let page = outgoing_page(&fixture, "src/o.rs", "O");
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "gaps", "{page}");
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
    assert_eq!(
        completeness["reasons"],
        json!(["unmeasuredSource"]),
        "{page}"
    );
    assert!(!codes(&page).contains(&"coverageIncomplete"), "{page}");
    let page = outgoing_page(&fixture, "src/o.rs", "P");
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "complete", "{page}");
    assert_eq!(completeness["boundSites"], 1, "{page}");
    assert_eq!(page["partial"], false, "{page}");
    assert!(!codes(&page).contains(&"coverageIncomplete"), "{page}");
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
        let page = incoming_page(&fixture, ("defs/k.rs", "K"), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["unprovenSites"], 1, "{page}");
        assert_eq!(completeness["gapDocuments"], u64::from(partial), "{page}");
        let reasons = completeness["reasons"].as_array().unwrap();
        assert_eq!(
            reasons.contains(&json!("unprovenMentions")),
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

/// Callers searched in some documents only come from those, so only those documents'
/// unmeasured source could hide one: a matching gap elsewhere leaves the answer complete.
#[test]
fn a_scoped_search_probes_only_the_documents_it_searches() {
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("other/hidden.rs", "fn H() {\n    wrap!(Target());\n}\n"),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let app = ["defs/target.rs", "src/a.rs"];
    let page = incoming_page_in(&fixture, ("defs/target.rs", "Target"), 50, Some(&app));
    assert_eq!(page["data"]["completeness"]["status"], "complete", "{page}");
    assert_eq!(page["data"]["completeness"]["gapDocuments"], 0, "{page}");
    let app = ["defs/target.rs", "src/a.rs", "other/hidden.rs"];
    let page = incoming_page_in(&fixture, ("defs/target.rs", "Target"), 50, Some(&app));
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

/// The incoming page for the declaration `name` in `path`, without a producer.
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
    let (mut page, unmeasured) = section_page(&read, &root, pin, None, None, (0, 50));
    page["data"]["completeness"]["gaps"] = first_places(&unmeasured);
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

/// A possibly stale external binding makes the answer partial, and a fresh one proves its call.
#[test]
fn an_external_call_is_proven_only_by_a_fresh_binding() {
    let mut fixture = PublishedFixture::new(
        &[("src/o.rs", "fn O() { ext(); }\n")],
        &[("src/o.rs", "external:pkg ext")],
    );
    for (stale, status) in [(false, "complete"), (true, "listed")] {
        if stale {
            // An unrelated native publication: the external binding becomes possibly stale.
            fixture.advance_native();
        }
        let page = outgoing_page(&fixture, "src/o.rs", "O");
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], status, "{page}");
        assert_eq!(page["partial"], stale, "{page}");
        assert_eq!(completeness["unprovenSites"], u64::from(stale), "{page}");
        assert_eq!(completeness["boundSites"], u64::from(!stale), "{page}");
        assert_eq!(page["data"]["calls"].as_array().unwrap().len(), 1, "{page}");
    }
}

/// #1701 review: a shown declaration whose facts name a missing proof row is a typed corrupt
/// read, never a short or empty proof set. Its only proof dropped, or one of its two proofs
/// missing beside a present one (a mixed set), fails the same way.
#[test]
fn a_dangling_declaration_proof_fails_typed() {
    for mixed in [false, true] {
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("src/a.rs", "fn A() { Target(); }\n"),
            ],
            &[("src/a.rs", "defs/target.rs")],
        );
        let caller = fixture.declaration("src/a.rs", "A").syntax_id.clone();
        let read = || fixture.store.sequence_at(&caller, fixture.pin, false);
        assert!(read().unwrap().is_some());
        assert_eq!(fixture.dangle_declaration_proof(&caller, mixed), 1);
        let error = read().unwrap_err();
        let integrity = error
            .downcast_ref::<crate::store::SelectedIntegrity>()
            .unwrap_or_else(|| panic!("mixed {mixed}: untyped {error:#}"));
        assert_eq!(
            integrity.0, "incompatible_index: semantic fact without provenance",
            "mixed {mixed}"
        );
    }
}

/// #1738: the issue's spurious gap samples. A format string, its captures, and string
/// literals and comments in an opaque token tree cannot hold a call, so documents that spell the name only there leave incoming calls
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
        let page = incoming_page(&fixture, ("defs/target.rs", "Target"), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{page}");
        assert_eq!(completeness["gapDocuments"], u64::from(partial), "{page}");
        assert_eq!(completeness["boundSites"], 1, "{page}");
        assert_eq!(
            completeness["status"],
            if partial { "gaps" } else { "complete" },
            "{page}"
        );
        assert_eq!(page["partial"], partial, "{page}");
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
        let page = outgoing_page(&fixture, "src/o.rs", root);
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
        let page = incoming_page(&fixture, ("src/lib.rs", name), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "gaps", "{name} {page}");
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "gaps", "{path} {page}");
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
        let page = outgoing_page(&fixture, "src/lib.rs", "caller");
        let completeness = &page["data"]["completeness"];
        let line = lib
            .lines()
            .position(|line| line.contains("include!"))
            .unwrap()
            + 1;
        assert_eq!(completeness["status"], "gaps", "{page}");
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
    let page = outgoing_page(&fixture, "src/lib.rs", "caller");
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/lib.rs","line":5}]),
        "{page}"
    );
    // The forwarding definition's `include!($file)` has no literal to look up, so it is a
    // gap too.
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
        let completeness = &page["data"]["completeness"];
        if shared {
            assert_eq!(completeness["gapDocuments"], 0, "{page}");
            assert_eq!(completeness["status"], "complete", "{page}");
        } else {
            assert_eq!(completeness["status"], "gaps", "{page}");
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
        assert_eq!(
            page["data"]["completeness"]["status"] != "complete",
            incoming,
            "{lib} {page}"
        );
        let page = outgoing_page(&fixture, "src/lib.rs", "caller");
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
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
        assert_eq!(page["data"]["completeness"]["gaps"], gaps, "{lib} {page}");
        let page = outgoing_page(&fixture, "src/lib.rs", "caller");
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
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
        assert_eq!(
            page["data"]["completeness"]["gaps"], gaps,
            "{header} {page}"
        );
        let page = outgoing_page(&fixture, "src/lib.rs", "caller");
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
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
    let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
    incoming_page(&fixture, ("src/lib.rs", "target"), 50)["data"]["completeness"].clone()
}

/// The 1-based line of the first line of `text` that contains `marker`.
fn line_of(text: &str, marker: &str) -> u64 {
    u64::try_from(text.lines().position(|line| line.contains(marker)).unwrap() + 1).unwrap()
}

/// #2154: a measured call whose callee is an expression has no name key, so no list has it.
/// If the callee spells the name, compared as a key is, the list isn't `complete`, and the
/// document is counted and named at that place.
#[test]
fn a_call_without_a_name_key_that_spells_the_name_is_a_gap() {
    for (name, call) in [
        ("target", "(target)()"),
        ("target", "((target))()"),
        ("target", "(r#target)()"),
        ("target", "(crate::target)()"),
        ("target", "(target::<u8>)()"),
        ("target", "(&target)()"),
        ("target", "(target as fn())()"),
        ("target", "let _ = { target }()"),
        ("target", "(if true { target } else { other })()"),
        ("target", "[target][0]()"),
        ("target", "((target)())()"),
        ("target", "(s.target)()"),
        ("target", "#[allow(unused)] (target)()"),
        // The name once as a callee with a key, and once as the value that is called.
        ("target", "({ target(); target })()"),
        // NFC, and U+212A, whose NFC form is `K`.
        ("caf\u{e9}", "(cafe\u{301})()"),
        ("\u{e9}cho", "(r#\u{e9}cho)()"),
        ("KEEP", "(\u{212A}EEP)()"),
    ] {
        let caller = format!("pub fn caller() {{\n    let _ = 1;\n    {call};\n}}\n");
        let fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", &format!("pub fn {name}() {{}}\n")),
                ("src/caller.rs", &caller),
            ],
            &[],
        );
        let page = incoming_page(&fixture, ("defs/target.rs", name), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "gaps", "{call} {page}");
        assert_eq!(completeness["unprovenMentions"], 1, "{call} {page}");
        assert_eq!(completeness["gapDocuments"], 1, "{call} {page}");
        assert_eq!(
            completeness["gapCandidates"][0]["path"], "src/caller.rs",
            "{call} {page}"
        );
        assert_eq!(completeness["gapCandidates"][0]["line"], 3, "{call} {page}");
    }
}

/// #2154: a callee without a name key that doesn't spell the name, or only where a call with
/// a key already has it, leaves the list as it is; so does a document the answer doesn't
/// search.
#[test]
fn other_calls_without_a_name_key_leave_the_list_complete() {
    for call in [
        "(other)()",
        "(targets)()",
        "(my_target)()",
        "(pick(\"target\"))()",
        "(other /* target */)()",
        "(other)(target)",
        "(pick('t'))()",
    ] {
        let lib = format!("pub fn target() {{}}\npub fn caller() {{\n    {call};\n}}\n");
        let completeness = target_completeness(&[("src/lib.rs", &lib)]);
        assert_eq!(completeness["status"], "complete", "{call} {completeness}");
        assert_eq!(completeness["gapDocuments"], 0, "{call} {completeness}");
    }
    // The inner call is in the list by its name; the outer one goes to what it returns.
    let completeness = target_completeness(&[(
        "src/lib.rs",
        "pub fn target() -> fn() { other }\npub fn caller() {\n    (target())();\n    (r#target())();\n}\n",
    )]);
    assert_eq!(completeness["gapDocuments"], 0, "{completeness}");
    assert_eq!(completeness["unprovenSites"], 2, "{completeness}");
    // The same with a raw name that starts outside ASCII.
    let fixture = PublishedFixture::new(
        &[(
            "src/lib.rs",
            "pub fn \u{e9}cho() -> fn() { other }\npub fn caller() {\n    (r#\u{e9}cho())();\n}\n",
        )],
        &[],
    );
    let page = incoming_page(&fixture, ("src/lib.rs", "\u{e9}cho"), 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["gapDocuments"], 0, "{page}");
    assert_eq!(completeness["callsInText"], "accounted", "{page}");
    // The `r` of a raw name is no name.
    for call in ["(r#\u{e9})()", "(r#other)()"] {
        let lib = format!("pub fn r() {{}}\npub fn caller() {{ {call}; }}\n");
        let fixture = PublishedFixture::new(&[("src/lib.rs", &lib)], &[]);
        let page = incoming_page(&fixture, ("src/lib.rs", "r"), 50);
        assert_eq!(page["data"]["completeness"]["gapDocuments"], 0, "{page}");
    }

    let files = [
        ("src/lib.rs", "pub fn target() {}\n"),
        ("tests/t.rs", "fn t() { (target)(); }\n"),
    ];
    let fixture = PublishedFixture::new(&files, &[]);
    let scoped = ["src/lib.rs"];
    let page = incoming_page_in(&fixture, ("src/lib.rs", "target"), 50, Some(&scoped));
    assert_eq!(page["data"]["completeness"]["status"], "complete", "{page}");
}

/// #2154: such a call counts beside what its document already counts for, under the more
/// serious cause.
#[test]
fn a_call_without_a_name_key_keeps_the_more_serious_cause() {
    for (body, cause) in [
        ("relay!(1);", "name"),
        ("relay!(\"target\");", "name"),
        ("relay!(include);", "include"),
    ] {
        let lib =
            format!("pub fn target() {{}}\npub fn caller() {{\n    {body}\n    (target)();\n}}\n");
        let completeness = target_completeness(&[("src/lib.rs", &lib)]);
        assert_eq!(completeness["status"], "gaps", "{body} {completeness}");
        assert_eq!(completeness["gapDocuments"], 1, "{body} {completeness}");
        assert_eq!(
            completeness["causes"],
            json!([{"cause": cause, "count": 1}]),
            "{body} {completeness}"
        );
    }
}

/// #2154: `callsInText` says that no searched document spells the name in unmeasured code, in a
/// string that counts, or in the callee of a call without a name key. It doesn't depend on the
/// status.
#[test]
fn a_text_search_that_finds_no_further_call_is_said() {
    let lib = |body: &str| format!("pub fn target() {{}}\npub fn caller() {{\n{body}\n}}\n");
    for (body, expected, status) in [
        ("    target();", true, "listed"),
        ("    relay!(other);", true, "complete"),
        ("    relay!(/* target */ other);", true, "complete"),
        ("    println!(\"target\");", true, "complete"),
        // A macro may build the name, which no text search finds.
        ("    relay!(\"other\");", true, "listed"),
        ("    relay!(include);", true, "gaps"),
        ("    let _ = include!(concat!(\"a\", \"b\"));", true, "gaps"),
        ("    relay!(target());", false, "gaps"),
        ("    relay!(r#target);", false, "gaps"),
        ("    relay!(\"target\");", false, "listed"),
        ("    (target)();", false, "gaps"),
        // Each fact counts beside a more serious cause.
        ("    relay!(include); relay!(target());", false, "gaps"),
        ("    relay!(include); relay!(\"target\");", false, "gaps"),
        ("    relay!(include); (target)();", false, "gaps"),
    ] {
        let completeness = target_completeness(&[("src/lib.rs", &lib(body))]);
        assert_eq!(completeness["status"], status, "{body} {completeness}");
        let field = completeness.get("callsInText");
        assert_eq!(field.is_some(), expected, "{body} {completeness}");
        assert!(field.is_none_or(|value| value == "accounted"), "{body}");
    }
    // Only functions and methods have the field.
    let fixture = PublishedFixture::new(&[("src/lib.rs", "pub struct Target;\n")], &[]);
    let page = incoming_page(&fixture, ("src/lib.rs", "Target"), 50);
    assert!(
        page["data"]["completeness"].get("callsInText").is_none(),
        "{page}"
    );
    // A file the answer doesn't search takes nothing away.
    let other = lib("    relay!(target());");
    let fixture = PublishedFixture::new(
        &[
            ("src/lib.rs", "pub fn target() {}\n"),
            ("src/other.rs", &other),
        ],
        &[],
    );
    for (searched, expected) in [(None, false), (Some(&["src/lib.rs"][..]), true)] {
        let page = incoming_page_in(&fixture, ("src/lib.rs", "target"), 50, searched);
        assert_eq!(
            page["data"]["completeness"].get("callsInText").is_some(),
            expected,
            "{page}"
        );
    }
}

/// #2154: a document that spells the name counts in `unprovenMentions` beside the cause
/// `include`, but once in the other counts, and it stays out of the candidates.
#[test]
fn a_mention_counts_beside_an_include() {
    let text =
        "pub fn target() {}\npub fn caller() {\n    relay!(include);\n    relay!(target());\n}\n";
    let completeness = target_completeness(&[("src/lib.rs", text)]);
    assert_eq!(completeness["unprovenMentions"], 1, "{completeness}");
    assert_eq!(completeness["unreadSource"], 1, "{completeness}");
    assert_eq!(completeness["gapDocuments"], 1, "{completeness}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"include","count":1}])
    );
    assert_eq!(
        completeness["reasons"],
        json!(["unprovenMentions", "unreadSource"])
    );
    assert!(
        completeness.get("gapCandidateCount").is_none(),
        "{completeness}"
    );
}

/// #2154: a bound that stops the search of an `include!` leaves it open what the text has.
#[test]
fn a_bound_that_stops_an_include_is_not_accounted() {
    let chain = |length: usize| {
        let mut files = vec![(
            "src/lib.rs".to_owned(),
            "pub fn target() {}\npub fn caller() { let _ = include!(\"i0.rs\"); }\n".to_owned(),
        )];
        for index in 0..length {
            let text = if index + 1 < length {
                format!("const _: () = include!(\"i{}.rs\");\n", index + 1)
            } else {
                "pub fn end() {}\n".to_owned()
            };
            files.push((format!("src/i{index}.rs"), text));
        }
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        target_completeness(&files)
    };
    let short = chain(2);
    assert_eq!(short["callsInText"], "accounted", "{short}");
    let long = chain(8);
    assert_eq!(long["status"], "gaps", "{long}");
    assert!(long.get("callsInText").is_none(), "{long}");
}

/// #2154: where the tokenizer stops, what follows isn't checked, so the field is absent: here
/// a string or an attribute with the name escaped. It is the same in an included text.
#[test]
fn a_tokenizer_that_stops_is_not_accounted() {
    for (body, expected) in [
        // A word before a quote, as an edition before 2021 reads them.
        (r#"relay!(prefix"ignored", "\x74arget");"#, false),
        (r#"relay!('a: loop { break'a; } "\x74arget");"#, false),
        (
            r#"relay!('a: loop { break'a; } #[serde(deserialize_with = "\x74arget")] struct S;);"#,
            false,
        ),
        // A syntax error. Outside the macro it stops only the reading of an included text: in the
        // file itself, the string is found.
        (r#"relay!('\z' "\x74arget");"#, false),
        (r#"let _ = '\z'; relay!("\x74arget");"#, false),
        // An include that isn't followed stops no check.
        (r#"relay!(include, "other");"#, true),
    ] {
        let caller = format!("pub fn caller() {{ {body} }}\n");
        let lib = "pub fn target() {}\n";
        let include = "const _: () = include!(\"piece.rs\");\n";
        for (files, searched) in [
            (vec![("src/lib.rs", lib), ("src/a.rs", &caller)], None),
            (
                vec![
                    ("src/lib.rs", lib),
                    ("src/a.rs", include),
                    ("src/piece.rs", &caller),
                ],
                Some(&["src/lib.rs", "src/a.rs"][..]),
            ),
        ] {
            let fixture = PublishedFixture::new(&files, &[]);
            let page = incoming_page_in(&fixture, ("src/lib.rs", "target"), 50, searched);
            let completeness = &page["data"]["completeness"];
            let listed = body.starts_with("let") && searched.is_none();
            let status = if listed { "listed" } else { "gaps" };
            assert_eq!(completeness["status"], status, "{body} {page}");
            let field = completeness.get("callsInText");
            assert_eq!(field.is_some(), expected, "{body} {page}");
        }
    }
}

/// #2154: a string passed to a macro that another spelling of its name shadows is kept, so the
/// field is absent.
#[test]
fn a_macro_shadowed_in_another_spelling_keeps_its_string() {
    let caller = "macro_rules! r#\u{e9}cho { ($s:literal) => { $s }; }\n\
        macro_rules! e\u{301}cho { ($s:literal) => { include!($s) }; }\n\
        pub fn caller() { let _ = r#\u{e9}cho!(\"target\"); }\n";
    let completeness =
        target_completeness(&[("src/lib.rs", "pub fn target() {}\n"), ("src/a.rs", caller)]);
    assert_eq!(completeness["status"], "gaps", "{completeness}");
    assert!(completeness.get("callsInText").is_none(), "{completeness}");
    // U+212A is another spelling of `K`; the macro is harmless, and the string is still kept.
    for (defined, called) in [("\u{212a}EEP", "KEEP"), ("KEEP", "\u{212a}EEP")] {
        let caller = format!(
            "macro_rules! {defined} {{ ($s:literal) => {{ $s }}; }}\n\
             pub fn caller() {{ let _ = {called}!(\"target\"); }}\n"
        );
        let completeness = target_completeness(&[
            ("src/lib.rs", "pub fn target() {}\n"),
            ("src/a.rs", &caller),
        ]);
        assert_eq!(completeness["status"], "listed", "{completeness}");
        assert!(completeness.get("callsInText").is_none(), "{completeness}");
    }
}

/// #2154: looking for calls without a name key reads only those of the searched files at this
/// basis, and a file's other calls only if one of them spells the name: never those of other
/// files or of a file's earlier version, however many files are searched.
#[test]
fn only_the_searched_files_are_read_for_calls_without_a_name_key() {
    let nested = |calls: usize| format!("fn f() {{ {} }}\n", "(target())(); ".repeat(calls));
    let plain = format!("fn g() {{ {} }}\n", "target(); ".repeat(30));
    let lib = "pub fn target() {}\nfn h() { target(); (target)(); }\n";
    let other = "fn k() { target(); (other)(); }\n";
    let old = nested(50);
    let mut files = vec![
        ("src/lib.rs".to_owned(), lib),
        ("src/nested.rs".to_owned(), old.as_str()),
        ("src/other.rs".to_owned(), other),
    ];
    files.extend((0..20).map(|n| (format!("src/p{n:02}.rs"), plain.as_str())));
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_bytes()))
        .collect();
    let (_state, workspace, store, earlier) = native_store(&files, None, &[]);
    std::fs::write(workspace.path().join("src/nested.rs"), nested(40)).unwrap();
    let (pin, _owner) = crate::index_coordinator::reconcile_workspace(
        &store,
        &crate::indexer::IndexOptions::new(workspace.path().to_owned()),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    let read = store.evidence_response().unwrap();
    let selected = read.selected(Some(pin)).unwrap();
    let count = |selected, keep: &dyn Fn(&str) -> bool, calls: usize, paths: &[&str]| {
        let found = read
            .mcp_calls_without_a_name(
                selected,
                &|key| keep(&key.path),
                &["target".to_owned()],
                &mut || Ok(()),
            )
            .unwrap();
        assert_eq!(found.read, calls);
        assert!(!found.unfinished);
        let found: Vec<_> = found.found.keys().map(|key| key.path.as_str()).collect();
        assert_eq!(found, paths);
    };
    // The earlier version is still there.
    let before = read.selected(Some(earlier)).unwrap();
    count(&before, &|path| path == "src/nested.rs", 100, &[]);
    let counted = |keep: &dyn Fn(&str) -> bool, calls, paths: &[&str]| {
        count(&selected, keep, calls, paths);
    };
    counted(&|path| path == "src/p00.rs", 0, &[]);
    counted(&|path| path == "src/other.rs", 1, &[]);
    counted(&|path| path == "src/lib.rs", 2, &["src/lib.rs"]);
    // Each inner call has a name key, and each outer one has none.
    counted(&|path| path == "src/nested.rs", 80, &[]);
    // 22 files, and all 23.
    counted(&|path| path != "src/nested.rs", 3, &["src/lib.rs"]);
    counted(&|_| true, 83, &["src/lib.rs"]);
}

/// #2154: every file that counts in `unreadSource` or `unverifiedIncludes` is named once, for
/// the first kind that applies, at its first place; those of `OUT_DIR` come last.
#[test]
fn unread_places_name_the_files_that_could_not_be_followed() {
    let out_dir = "pub fn o() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/p.rs\")); }\n";
    let computed = "pub fn c() {}\npub fn d() { let _ = include!(concat!(\"a\", \"b\")); }\n";
    let both = format!("{out_dir}{computed}");
    let fixture = PublishedFixture::new(
        &[
            ("src/a.rs", out_dir),
            ("src/b.rs", both.as_str()),
            ("src/c.rs", "pub fn x() {}\nmod missing;\n"),
            (
                "src/d.rs",
                "mod missing;\npub fn d() { relay!(include); }\n",
            ),
            ("src/lib.rs", "pub fn target() {}\npub struct Target;\n"),
        ],
        &[],
    );
    for name in ["target", "Target"] {
        let page = incoming_page(&fixture, ("src/lib.rs", name), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(
            completeness["unreadPlaces"],
            json!([
                {"path":"src/b.rs","line":3,"kind":"include"},
                {"path":"src/c.rs","line":2,"kind":"module"},
                {"path":"src/d.rs","line":2,"kind":"include"},
                {"path":"src/a.rs","line":1,"kind":"outDir"},
            ]),
            "{page}"
        );
        assert!(completeness.get("unreadPlacesMore").is_none(), "{page}");
    }
    // Outside the searched files, only a module counts.
    let page = incoming_page_in(
        &fixture,
        ("src/lib.rs", "target"),
        50,
        Some(&["src/lib.rs"]),
    );
    assert_eq!(
        page["data"]["completeness"]["unreadPlaces"],
        json!([
            {"path":"src/c.rs","line":2,"kind":"module"},
            {"path":"src/d.rs","line":1,"kind":"module"},
        ]),
        "{page}"
    );
}

/// #2154: at most eight files and 1,024 bytes; the rest are counted.
#[test]
fn unread_places_stay_within_their_bounds() {
    use crate::store::unmeasured::{PLACE_BYTES, PLACES, Textual, UnreadPlace};
    let places = |path: &str, listed: usize, outputs: usize, documents: u64| {
        let place = |kind| UnreadPlace {
            path: path.to_owned(),
            line: 7,
            kind,
        };
        Textual {
            places: [
                vec![place("include"); listed],
                vec![place("outDir"); outputs],
            ],
            unread_documents: documents,
            ..Default::default()
        }
        .unread_places()
    };
    let (rows, more) = places("a.rs", 7, 3, 12);
    assert_eq!((rows.len(), more), (PLACES, 4));
    assert_eq!(rows[6]["kind"], "include");
    assert_eq!(rows[7]["kind"], "outDir");
    let (rows, more) = places(&"d/".repeat(100), 8, 0, 8);
    assert!(rows.len() < 8 && !rows.is_empty());
    assert!(serde_json::to_vec(&rows).unwrap().len() <= PLACE_BYTES);
    assert_eq!(more, 8 - rows.len() as u64);
    // The bytes are those of the JSON text, where a quote takes two and a control character six.
    for (path, fits) in [
        ("\"".repeat(480), 1),
        ("\"".repeat(500), 0),
        ("\u{1}".repeat(160), 1),
        ("\u{1}".repeat(170), 0),
    ] {
        let (rows, more) = places(&path, 1, 0, 1);
        assert_eq!((rows.len(), more), (fits, 1 - fits as u64), "{path:?}");
        assert!(serde_json::to_vec(&rows).unwrap().len() <= PLACE_BYTES);
    }
    assert_eq!(places(&"d/".repeat(600), 1, 0, 1), (vec![], 1));
    assert_eq!(places("a.rs", 0, 0, 0), (vec![], 0));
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
            let page = outgoing_page(&fixture, "src/lib.rs", "caller");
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
    assert_eq!(completeness["status"], "gaps", "{completeness}");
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
            let page = outgoing_page(&fixture, "src/lib.rs", "caller");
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
            .mcp_native_incoming(
                &root.syntax_id,
                Some(pin),
                Some("rust-analyzer"),
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        found.relation.unmeasured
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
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
/// the answer does not search: here a scope that leaves the facade out.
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
    let page = incoming_page_in(&fixture, ("defs/target.rs", "Target"), 50, Some(&app));
    let completeness = &page["data"]["completeness"];
    assert_eq!(
        completeness["gaps"],
        json!([{"path":"other/facade.rs","line":1}]),
        "{page}"
    );
    assert_eq!(completeness["status"], "gaps", "{page}");
    // Without the rename, the same answer is complete.
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("src/a.rs", "fn A() { Target(); }\n"),
            ("other/facade.rs", "pub use std::include;\npub fn f() {}\n"),
        ],
        &[("src/a.rs", "defs/target.rs")],
    );
    let page = incoming_page_in(&fixture, ("defs/target.rs", "Target"), 50, Some(&app));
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
            blockers.then(Default::default),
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
        Some(Default::default()),
        &mut || Ok(()),
        &mut |_, document| {
            read.mcp_classify_unmeasured(document, &["Target".into()], &mut unmeasured)
        },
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

/// The documents that leave any list of `Target`'s callers with a gap, at `pin`: their first
/// place and its cause. `searched`: the documents the answer searches, or all.
fn blocking(
    store: &crate::store::Store,
    pin: crate::model::IndexPin,
    searched: Option<&[&str]>,
) -> Vec<(String, u64, &'static str)> {
    let read = store.evidence_response().unwrap();
    let selected = read.selected(Some(pin)).unwrap();
    let mut unmeasured = crate::store::unmeasured::Unmeasured {
        textual: Some(Default::default()),
        ..Default::default()
    };
    read.mcp_scope_each(
        &selected,
        &|key: &crate::native_records::DocumentKey| {
            searched.is_none_or(|paths| paths.contains(&key.path.as_str()))
        },
        true,
        Some(Default::default()),
        &mut || Ok(()),
        &mut |_, document| {
            read.mcp_classify_unmeasured(document, &["Target".into()], &mut unmeasured)
        },
    )
    .unwrap();
    let textual = unmeasured.textual.unwrap();
    textual
        .blocking
        .iter()
        .map(|gap| (gap.path.clone(), gap.line, gap.cause))
        .collect::<Vec<_>>()
}

/// #2154: a publication that only adds evidence keeps what the publication of its captured
/// files found for their modules. The next publication of an index looks again.
#[test]
#[cfg(feature = "test-support")]
fn evidence_alone_keeps_what_was_found_for_the_modules() {
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;
    // A second candidate for `mod endpoint;` that isn't indexed.
    const DECOY: &str = "src/endpoint/mod.rs";
    let add = |root: &std::path::Path| std::fs::create_dir_all(root.join(DECOY)).unwrap();
    let remove = |root: &std::path::Path| std::fs::remove_dir(root.join(DECOY)).unwrap();
    for gap_first in [false, true] {
        let fixture = if gap_first {
            ReferenceFixture::split_with_module(add, remove)
        } else {
            ReferenceFixture::split_with_module(|_| {}, add)
        };
        assert_ne!(fixture.pin, fixture.native_pin);
        assert_eq!(
            fixture.native_revision(fixture.native_pin),
            fixture.native_revision(fixture.pin)
        );
        let line = fixture.source_text().lines().count() as u64;
        let gap = [("src/lib.rs".to_owned(), line, "include")];
        let expected = |gapped: bool| if gapped { gap.to_vec() } else { Vec::new() };
        let first = expected(gap_first);
        assert_eq!(blocking(&fixture.store, fixture.native_pin, None), first);
        assert_eq!(blocking(&fixture.store, fixture.pin, None), first);
        let next = fixture.advance();
        assert_ne!(
            fixture.native_revision(next),
            fixture.native_revision(fixture.pin)
        );
        assert_eq!(blocking(&fixture.store, next, None), expected(!gap_first));
    }
}

/// #2154: the last look is before a publication writes its rows. A file that appears or goes
/// away between the looks counts at once, and after them from the next publication on, for a local and for a full one. It is in
/// an ignored folder: a change in a captured one stops the publication.
#[test]
fn a_module_file_that_changes_before_the_commit_counts_from_the_next_publication() {
    for full in [false, true] {
        let (_state, workspace, store, pin) = native_store(
            &[
                (".gitignore", b"src/lib/\n"),
                ("src/lib/note", b""),
                ("src/target.rs", b"pub fn Target() {}\n"),
                ("src/lib.rs", b"mod target;\nmod hidden;\n"),
                ("src/hidden/mod.rs", b"// the indexed candidate\n"),
            ],
            None,
            &[],
        );
        assert_eq!(blocking(&store, pin, None), []);
        let gap = [("src/lib.rs".to_owned(), 2, "include")];
        let hidden = workspace.path().join("src/lib/hidden.rs");
        // `between` runs after the first look and before the last.
        let publish = |text: &str, between: &(dyn Fn() + Sync)| {
            std::fs::write(workspace.path().join("src/target.rs"), text).unwrap();
            let mut options = crate::indexer::IndexOptions::new(workspace.path().to_owned());
            if full {
                // Other options than the head's allow no local publication.
                options.max_file_bytes -= text.len() as u64;
            }
            let (next, _owner) = crate::index_coordinator::reconcile_workspace(
                &store,
                &options,
                &crate::model::CancelFlag::default(),
                |progress| {
                    if progress.phase.starts_with("mode:") {
                        let mode = if full { "mode:full" } else { "mode:local" };
                        assert_eq!(progress.phase, mode);
                        between();
                    }
                },
            )
            .unwrap();
            next
        };
        let at = hidden.clone();
        store.set_publication_before_commit_hook_for_tests(move || {
            std::fs::write(at, "fn h() { crate::target::Target(); }\n").unwrap();
        });
        let first = publish("pub fn Target() {}\n\n", &|| {});
        assert!(hidden.exists());
        assert_eq!(blocking(&store, first, None), [], "{full}");

        let at = hidden.clone();
        store.set_publication_before_commit_hook_for_tests(move || {
            std::fs::remove_file(at).unwrap();
        });
        let second = publish("pub fn Target() {}\n\n\n", &|| {});
        assert!(!hidden.exists());
        assert_eq!(blocking(&store, second, None), gap, "{full}");

        let third = publish("pub fn Target() {}\n", &|| {});
        assert_eq!(blocking(&store, third, None), [], "{full}");

        let add = || std::fs::write(&hidden, "").unwrap();
        let fourth = publish("pub fn Target() {}\n\n", &add);
        assert_eq!(blocking(&store, fourth, None), gap, "{full}");
        let remove = || std::fs::remove_file(&hidden).unwrap();
        let fifth = publish("pub fn Target() {}\n", &remove);
        assert_eq!(blocking(&store, fifth, None), [], "{full}");
    }
}

/// #2154: a `mod name;` whose file exists but isn't indexed could hide a caller, so the list
/// has a gap at it, also if `paths` leaves its file out. What is found is stored with the
/// publication: an answer at its basis doesn't change when the file goes away, and the next
/// publication looks again.
#[test]
fn a_module_whose_file_is_not_indexed_is_a_gap() {
    let (_state, workspace, store, pin) = native_store(
        &[
            (".gitignore", b"hidden.rs\n"),
            ("src/target.rs", b"pub fn Target() {}\n"),
            ("src/lib.rs", b"mod target;\nmod hidden;\n"),
            ("src/hidden.rs", b"fn h() { crate::target::Target(); }\n"),
            ("src/hidden/mod.rs", b"// another candidate, indexed\n"),
        ],
        None,
        &[],
    );
    let gap = [("src/lib.rs".to_owned(), 2, "include")];
    assert_eq!(blocking(&store, pin, None), gap);
    assert_eq!(blocking(&store, pin, Some(&["src/target.rs"])), gap);

    std::fs::remove_file(workspace.path().join("src/hidden.rs")).unwrap();
    assert_eq!(blocking(&store, pin, None), gap, "the basis is fixed");
    // An edit of another file publishes again, and that looks again.
    std::fs::write(
        workspace.path().join("src/target.rs"),
        "pub fn Target() {}\n\n",
    )
    .unwrap();
    let (next, _owner) = crate::index_coordinator::reconcile_workspace(
        &store,
        &crate::indexer::IndexOptions::new(workspace.path().to_owned()),
        &crate::model::CancelFlag::default(),
        |_| {},
    )
    .unwrap();
    assert_ne!(next, pin);
    assert_eq!(blocking(&store, next, None), []);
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
        let page = incoming_page(&fixture, ("src/lib.rs", "target"), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["gaps"], gaps, "{tests} {inputs} {page}");
    }
    // A scope that leaves the included file out does not search it, so the include is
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
    let page = incoming_page_in(
        &fixture,
        ("defs/target.rs", "Target"),
        50,
        Some(&["defs/target.rs", "src/a.rs", "src/sub/tests.rs"]),
    );
    assert_eq!(
        page["data"]["completeness"]["gaps"],
        json!([{"path":"src/sub/tests.rs","line":1}]),
        "{page}"
    );
    let page = incoming_page_in(
        &fixture,
        ("defs/target.rs", "Target"),
        50,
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
        let page = incoming_page(&fixture, ("src/lib.rs", "open_store"), 50);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "gaps", "{macros} {page}");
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
        let page = incoming_page(&fixture, ("src/lib.rs", "open_store"), 50);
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
        let summary = json!({"status":"listed","gapDocuments":gaps});
        row["list"] = completeness::list_marker(&summary, scope).unwrap();
        let complete = json!({"status":"complete","gapDocuments":0});
        let mut done = json!({"path":"a.rs"});
        done["list"] = completeness::list_marker(&complete, scope).unwrap();
        (serde_json::to_vec(&row).unwrap().len() - bare)
            .max(serde_json::to_vec(&done).unwrap().len() - bare)
    };
    let calls = Some(completeness::NATIVE_CALLS);
    for (marker, sentence, bytes) in [
        (wire(max, calls), CALLERS, 81),
        (wire(1, calls), CALLEES, 68),
        (wire(max, None), REFERENCES, 59),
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
            Some(Default::default()),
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

/// #1795: the page of `limit` callers of `open_store` in `src/lib.rs` from `offset`, with its
/// summary as emitted.
fn textual_page_at(fixture: &PublishedFixture, offset: usize, limit: usize) -> Value {
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration("src/lib.rs", "open_store");
    let (page, _) = section_page(
        &read,
        root,
        fixture.pin,
        Some(PRODUCER),
        None,
        (offset, limit),
    );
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
    assert_eq!(completeness["status"], "gaps", "{page}");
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

/// #1795 P1: a user macro's literal that does not spell the name is `macroText`: the answer
/// is `textual`, names no place, and says what no text search can see.
#[test]
fn a_floor_document_leaves_the_answer_textual() {
    let fixture = textual_fixture(&[(
        "src/a.rs",
        "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
    )]);
    let page = textual_page_at(&fixture, 0, 50);
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["status"], "listed", "{page}");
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
    assert_eq!(page["partial"], true, "{page}");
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
        assert_eq!(completeness["status"], "listed", "{page}");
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
    assert_eq!(completeness["status"], "listed", "{page}");
    assert_eq!(completeness["gapDocuments"], 0, "{page}");
    assert_eq!(
        completeness["unprovenSites"],
        page["data"]["callers"].as_array().unwrap().len(),
        "{page}"
    );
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
    assert_eq!(completeness["status"], "listed", "{page}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"included","count":1}]),
        "{page}"
    );
    assert_eq!(
        completeness["reasons"],
        json!(["unprovenSites", "included"]),
        "{page}"
    );
    assert_eq!(completeness["included"], 1, "{page}");
    assert!(
        page["data"]["callers"]
            .to_string()
            .contains("src/inputs.rs"),
        "{page}"
    );
}

/// #1795, #1972: every page says how the whole relation stands, and counts all of it.
#[test]
fn every_page_says_how_the_whole_relation_stands() {
    let fixture = textual_fixture(&[
        (
            "src/a.rs",
            "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
        ),
        ("src/b.rs", "pub fn b() { crate::open_store(); }\n"),
    ]);
    for (offset, truncated) in [(0, true), (1, false)] {
        let page = textual_page_at(&fixture, offset, 1);
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "listed", "{page}");
        assert_eq!(
            completeness["reasons"],
            json!(["unprovenSites", "macroText"]),
            "{page}"
        );
        assert_eq!(completeness["unprovenSites"], 2, "{page}");
        assert_eq!(completeness["macroText"], 1, "{page}");
        assert_eq!(completeness["truncated"], truncated, "{page}");
        assert_eq!(page["partial"], true, "{page}");
    }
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
    assert_eq!(completeness["status"], "listed", "{alone}");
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
            .contains("1 file with unverified `OUT_DIR` includes")
    );
    assert!(!alone.to_string().contains("generated"), "{alone}");
    // The number is of files, however many such includes a file has.
    let twice = page_of(format!("{shape}{shape}"));
    let completeness = &twice["data"]["completeness"];
    assert_eq!(completeness["unverifiedIncludes"], 1, "{twice}");
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .contains("1 file with unverified `OUT_DIR` includes"),
        "{twice}"
    );
    let mixed = page_of(format!("{shape}{literal}"));
    let completeness = &mixed["data"]["completeness"];
    assert_eq!(completeness["status"], "listed", "{mixed}");
    assert_eq!(
        completeness["causes"],
        json!([{"cause":"literal","count":1}])
    );
    assert_eq!(completeness["unverifiedIncludes"], 1);
    assert_eq!(completeness["gapCandidates"][0]["line"], 3);
    assert_eq!(completeness["gaps"][0]["cause"], "unverifiedInclude");
    let blocked = page_of(format!("{shape}{computed}"));
    let completeness = &blocked["data"]["completeness"];
    assert_eq!(completeness["status"], "gaps", "{blocked}");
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
    assert_eq!(
        completeness["reasons"],
        json!(["unreadSource", "unprovenSites", "unverifiedInclude"])
    );
    // The disclosure stays, whichever reason decides the status.
    assert!(
        completeness["note"]
            .as_str()
            .unwrap()
            .contains("1 file with unverified `OUT_DIR` includes"),
        "{blocked}"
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
    assert_eq!(named["data"]["completeness"]["status"], "gaps");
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
        assert_eq!(completeness["status"], "listed", "{page}");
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
        assert_eq!(completeness["status"], "listed", "{text} {page}");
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
        assert_eq!(completeness["status"], "gaps", "{page}");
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
            if bounds == 0 { "listed" } else { "gaps" },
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
    for (more, constructor_calls, offset, next) in [
        (completeness::More::None, false, 0, None),
        (
            completeness::More::None,
            false,
            max as usize,
            Some(max as usize),
        ),
        (
            completeness::More::Unnamed,
            false,
            max as usize,
            Some(max as usize),
        ),
        (
            completeness::More::None,
            true,
            max as usize,
            Some(max as usize),
        ),
    ] {
        let sites = completeness::Sites {
            relation: completeness::Relation::Callers,
            tally: completeness::Tally {
                bound: max,
                unproven: max,
                unproven_bindings: completeness::UnprovenBindings {
                    points_here: max,
                    points_elsewhere: max,
                    no_target: max,
                    stale: max,
                },
                bound_before: max,
            },
            unmeasured: &unmeasured,
            more,
            constructor_calls,
            // Never of a closure, which has no name, or of a constructor, which is in a class.
            exported_in_value: more == completeness::More::None && !constructor_calls,
            mostly_uses: (more == completeness::More::None && !constructor_calls)
                .then_some(crate::store::mcp_read::OtherUses::NotChecked),
            page: completeness::SectionPage {
                offset,
                next,
                pinned: false,
                observed: false,
                no_file: false,
            },
            producer_calls: max,
        };
        let value = sites.value();
        assert!(value["gapCandidates"].to_string().len() <= 2048, "{value}");
        assert!(value["gaps"].to_string().len() <= 1024, "{value}");
        assert!(value["note"].to_string().len() <= 640, "{}", value["note"]);
        assert!(
            value.to_string().len() <= 4608,
            "{}",
            value.to_string().len()
        );
    }
}

/// #1972: a filter that leaves no file to search doesn't hide what holds without it: a page
/// that isn't pinned, a handler that was only observed, and an include that can bring in source
/// from outside the filter (#1802). It does hide what a closure leaves out.
#[test]
fn a_list_without_a_file_keeps_its_other_reasons() {
    use crate::store::unmeasured::{Cause, Textual, Unmeasured};
    let list = |relation, outside: u64, offset, observed, more| {
        let mut textual = Textual {
            outside,
            ..Default::default()
        };
        if outside > 0 {
            textual.causes.insert(Cause::Include.code(), outside);
        }
        completeness::Sites {
            relation,
            tally: Default::default(),
            unmeasured: &Unmeasured {
                documents: outside,
                samples: Vec::new(),
                textual: (relation == completeness::Relation::Callers).then_some(textual),
            },
            more,
            // #2006: this too is left out.
            constructor_calls: relation == completeness::Relation::Callers,
            exported_in_value: false,
            mostly_uses: None,
            page: completeness::SectionPage {
                offset,
                next: None,
                pinned: false,
                observed,
                no_file: true,
            },
            producer_calls: 0,
        }
        .value()
    };
    use completeness::{More, Relation::*};
    for (value, reasons, note) in [
        (
            list(Callers, 0, 0, false, More::Unnamed),
            json!(["noFileSelected"]),
            "No indexed file to search for callers matches `paths`.",
        ),
        (
            list(Callers, 1, 5, false, More::None),
            json!(["unreadSource", "basisNotPinned", "noFileSelected"]),
            "outside the searched documents",
        ),
        (
            list(Callees, 0, 0, true, More::LeftOut(2)),
            json!(["noFileSelected", "observedOnly"]),
            "No indexed file to search for callees matches `paths`; that this function",
        ),
    ] {
        assert_eq!(value["status"], "gaps", "{value}");
        assert_eq!(value["reasons"], reasons, "{value}");
        assert_eq!(value["truncated"], false, "{value}");
        assert!(value.get("closureCallsLeftOut").is_none(), "{value}");
        assert!(value["note"].as_str().unwrap().contains(note), "{value}");
    }
}

/// #1972: the files that spell the name are counted even when none of them fits in the list, and
/// calls left out as proven elsewhere don't make an empty list's note claim more.
#[test]
fn a_candidate_that_does_not_fit_is_still_counted() {
    use crate::store::unmeasured::{Cause, Textual, Unmeasured};
    let summary = |bounds: u64| {
        let mut textual = Textual::default();
        if bounds > 0 {
            textual.causes.insert(Cause::Bounds.code(), bounds);
        }
        completeness::Sites {
            relation: completeness::Relation::Callers,
            tally: Default::default(),
            unmeasured: &Unmeasured {
                documents: bounds,
                samples: Vec::new(),
                textual: Some(textual),
            },
            more: completeness::More::None,
            constructor_calls: false,
            exported_in_value: false,
            mostly_uses: None,
            page: completeness::SectionPage {
                offset: 0,
                next: None,
                pinned: true,
                observed: false,
                no_file: false,
            },
            producer_calls: 0,
        }
        .value()
    };
    let value = summary(1);
    assert_eq!(value["status"], "gaps", "{value}");
    assert_eq!(value["reasons"], json!(["unprovenMentions"]), "{value}");
    assert_eq!(value["gapCandidates"], json!([]), "{value}");
    assert_eq!(value["gapCandidateCount"], 1, "{value}");
    let value = summary(0);
    assert_eq!(value["status"], "complete", "{value}");
    assert_eq!(
        value["note"],
        "All 0 retained native name matches are bound here; no unmeasured source in scope was found to match the name."
    );
}

/// #1690: the producer-call clause is in the note at any count, and its longest forms keep the
/// note's bound. Nothing else in the summary depends on it.
#[test]
fn the_producer_call_clause_fits_the_note_at_any_count() {
    use crate::store::unmeasured::Textual;
    let summary = |n: u64, next: Option<usize>, producer_calls: u64| {
        let mut textual = Textual {
            searched: n,
            unverified_includes: n,
            outside: n,
            ..Default::default()
        };
        for code in crate::store::unmeasured::CAUSES {
            textual.causes.insert(code, n);
        }
        completeness::Sites {
            relation: completeness::Relation::Callers,
            tally: completeness::Tally {
                bound: n,
                unproven: n,
                ..Default::default()
            },
            unmeasured: &crate::store::unmeasured::Unmeasured {
                documents: n,
                samples: Vec::new(),
                textual: Some(textual),
            },
            more: completeness::More::None,
            constructor_calls: false,
            exported_in_value: false,
            mostly_uses: None,
            page: completeness::SectionPage {
                offset: next.unwrap_or(0),
                next,
                pinned: next.is_none(),
                observed: false,
                no_file: false,
            },
            producer_calls,
        }
        .value()
    };
    for n in [9_999_999, (1_u64 << 53) - 1] {
        let clause = format!("; {n} producer calls also listed, not counted.");
        for next in [None, Some(n as usize)] {
            let mut with = summary(n, next, n);
            let mut without = summary(n, next, 0);
            let note = with["note"].as_str().unwrap().to_owned();
            let base = without["note"].as_str().unwrap().to_owned();
            assert!(with["note"].to_string().len() <= 640, "{note}");
            assert_eq!(note, format!("{}{clause}", base.strip_suffix('.').unwrap()));
            with["note"].take();
            without["note"].take();
            assert_eq!(with, without);
        }
    }
}

/// #1795 N9: only callers have the text search's reasons.
#[test]
fn outgoing_calls_have_no_text_reason() {
    let fixture = textual_fixture(&[(
        "src/a.rs",
        "pub fn a() {\n    let _ = relay!(\"read failed\");\n}\n",
    )]);
    let page = outgoing_page(&fixture, "src/lib.rs", "caller");
    let completeness = &page["data"]["completeness"];
    assert_eq!(completeness["reasons"], json!(["unprovenSites"]), "{page}");
    assert!(completeness["causes"].is_null(), "{page}");
}
