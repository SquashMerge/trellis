use super::test_support::{owner, required_call, with_lines};
use super::*;
use crate::store::mcp_read::{McpIncomingCallWithLines, McpIncomingWithLines};

/// #660: the owner and callers' languages are the answer's; others are omitted.
#[test]
fn incoming_carries_semantic_status_for_the_answers_languages() {
    use crate::model::SemanticStatus::{CatchingUp, NeedsReimport};
    let mut pending = super::test_support::pending_tiers(&[
        ("javascript", NeedsReimport, "re-import required"),
        ("python", CatchingUp, "re-import pending"),
    ]);
    let incoming = |tiers: &Tiers| {
        incoming(
            &json!(1),
            fixture(1, false, 0),
            &crate::store::McpSemantic::syntax_only(crate::graph_query::NO_PRODUCER_NOTE, 0),
            tiers,
            false,
            std::path::Path::new("/workspace"),
            false,
            true,
        )
        .unwrap()
        .unwrap()
    };
    assert_eq!(incoming(&Default::default())["semanticStatus"], json!([]));
    assert_eq!(
        incoming(&pending)["semanticStatus"],
        json!([{"language":"javascript","state":"needsReimport","reason":"re-import required"}])
    );
    pending[3].pending = None;
    assert_eq!(incoming(&pending)["semanticStatus"], json!([]));
}

fn fixture(calls: usize, has_more: bool, diagnostic: usize) -> McpIncomingWithLines {
    let outgoing = with_lines(crate::store::mcp_read::McpOutgoing {
        owner: owner(),
        calls: (0..calls).map(|_| required_call(false)).collect(),
        has_more,
    });
    let mut selected = outgoing.owner;
    selected.selected.coverage[0].state = "complete".into();
    selected.selected.coverage[0].diagnostic = Some("x".repeat(diagnostic));
    let calls = outgoing
        .calls
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            let mut call = item.selected.call;
            call.id = format!("cid:v1:{i}");
            McpIncomingCallWithLines {
                call,
                caller: selected.selected.declaration.clone(),
                content_hash: selected.selected.content_hash.clone(),
                source: item.source,
                callee_text: "Target".into(),
                coverage: selected.selected.coverage[0].clone(),
                provenance: selected.selected.provenance[0].clone(),
            }
        })
        .collect();
    McpIncomingWithLines {
        selected,
        calls,
        same_name_declarations: 3,
        scope: [[0; 5], [0; 5], [0; 5], [2, 2, 0, 0, 4], [0; 5]],
        has_more,
        bound_elsewhere_omitted: 0,
        points_elsewhere_omitted: 0,
        points_elsewhere_unproven: 0,
        unmeasured: Default::default(),
        before: None,
        end: None,
    }
}
fn project(result: McpIncomingWithLines, modern: bool) -> Option<Value> {
    incoming(
        &json!(1),
        result,
        &crate::store::McpSemantic::syntax_only(crate::graph_query::NO_PRODUCER_NOTE, 0),
        &Default::default(),
        false,
        std::path::Path::new("/workspace"),
        false,
        modern,
    )
    .unwrap()
}
#[test]
fn incoming_empty_and_required_item_closed_shape() {
    for modern in [false, true] {
        let empty = project(fixture(0, false, 0), modern).unwrap();
        let data = &empty["data"];
        // #1700 adds the page; #1684 the reference sample and its coverage; #1690 the
        // producer calls.
        assert_eq!(data.as_object().unwrap().len(), 17);
        assert_eq!(
            data["producerCalls"],
            json!({"total":0,"omitted":0,"provenance":[]})
        );
        assert_eq!(
            data["references"],
            json!({"total":0,"omitted":0,"items":[],"provenance":[]})
        );
        assert_eq!(data["referenceCoverage"], json!({"gapDocuments":0}));
        // #1790: the page is a cursor only, and an empty list has no first row to mark.
        assert_eq!(data["page"], json!({"offset":0,"nextOffset":null}));
        assert_eq!(data["callers"], json!([]));
        assert!(data.get("stableLookupKey").is_some_and(Value::is_null));
        assert_eq!(data["semanticBases"], json!([]));
        assert_eq!(data["documents"], json!([]));
        assert_eq!(data["coverage"].as_array().unwrap().len(), 1);
        assert_eq!(data["provenance"].as_array().unwrap().len(), 1);
        assert_eq!(
            data["match"]["limitations"],
            json!([
                "aliases",
                "functionValues",
                "reExports",
                "dynamicDispatch",
                "opaqueMacros",
                "sameNameDeclarations"
            ])
        );
        assert_eq!(data["match"]["sameNameDeclarations"], 3);
        assert_eq!(
            data["scopeCoverage"][3]["coverage"],
            json!({"selected":2,
            "complete":2,"partial":0,"failed":0,"unselected":4})
        );
        assert_eq!(empty["partial"], false);
        assert_eq!(empty["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(empty["warnings"][0]["code"], "syntaxOnly");
        let full = project(fixture(1, false, 0), modern).unwrap();
        let caller = &full["data"]["callers"][0];
        // #1790: the first caller also carries the answer's status.
        assert_eq!(
            caller["list"],
            json!({"scope":"nativeCalls","status":full["data"]["completeness"]["status"],
                "gapDocuments":full["data"]["completeness"]["gapDocuments"]})
        );
        assert_eq!(caller.as_object().unwrap().len(), 22);
        assert_eq!(caller["callerRole"], "production");
        assert_eq!(caller["callerDisplayKey"], "a.js#Owner");
        assert_eq!(caller["calleeText"], "Target");
        assert_eq!(caller["binding"], Value::Null);
        assert_eq!(caller["matchedBy"], "name");
        assert_eq!(full["partial"], true);
        assert_eq!(full["data"]["documents"].as_array().unwrap().len(), 1);
        assert_eq!(full["data"]["callers"][0]["doc"], 0);
        assert_eq!(full["warnings"].as_array().unwrap().len(), 1);
        let frame = json!({"jsonrpc":"2.0","id":1,
            "result":crate::mcp::tools::result("trellis_incoming_calls",full,modern)});
        assert!(serde_json::to_vec(&frame).unwrap().len() <= crate::mcp::wire::RESPONSE_BYTES);
    }
}
/// `src/a.ts` sorts before `src/b.js` by path bytes, so only the #22 language rank puts
/// the JavaScript coverage row first.
#[test]
fn javascript_coverage_sorts_before_typescript() {
    let mut result = fixture(1, false, 0);
    result.selected.selected.coverage[0].language = "typescript".into();
    result.selected.selected.coverage[0].document_path = "src/a.ts".into();
    let item = &mut result.calls[0];
    item.coverage.language = "javascript".into();
    item.coverage.document_path = "src/b.js".into();
    for document in [
        std::sync::Arc::make_mut(&mut item.call.document),
        std::sync::Arc::make_mut(&mut item.caller.document),
        &mut item.source.document.document,
        &mut item.provenance.document,
    ] {
        document.language = "javascript".into();
        document.path = "src/b.js".into();
    }
    let envelope = project(result, true).unwrap();
    let rows: Vec<(&str, &str)> = envelope["data"]["coverage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["language"].as_str().unwrap(),
                row["documentPath"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [("javascript", "src/b.js"), ("typescript", "src/a.ts")]
    );
}
#[test]
fn incoming_scope_has_five_rows() {
    for modern in [false, true] {
        let mut result = fixture(1, false, 0);
        result.scope[4] = [1, 1, 0, 0, 0];
        let envelope = project(result, modern).unwrap();
        let rows = envelope["data"]["scopeCoverage"].as_array().unwrap();
        let languages: Vec<&str> = rows
            .iter()
            .map(|row| row["language"].as_str().unwrap())
            .collect();
        assert_eq!(
            languages,
            ["java", "rust", "python", "javascript", "typescript"]
        );
        assert_eq!(rows[4]["coverage"]["selected"], 1);
    }
}
#[test]
fn incoming_scope_and_limit_are_independent_of_emitted_calls() {
    let mut result = fixture(1, true, 0);
    result.scope[3] = [2, 1, 1, 0, 4];
    result.calls[0].caller.role = crate::native_evidence::DeclarationRole::Test;
    let envelope = project(result, true).unwrap();
    // #1674: a partial scope tuple whose unmeasured source holds no site does not label the
    // answer; the cut list does.
    assert_eq!(envelope["warnings"][0]["code"], "syntaxOnly");
    assert_eq!(envelope["partial"], true);
    assert_eq!(envelope["data"]["completeness"]["truncated"], true);
    assert_eq!(envelope["data"]["callers"][0]["callerRole"], "test");
    assert_eq!(envelope["truncationReason"], "limit");
    assert_eq!(
        envelope["data"]["scopeCoverage"][3]["coverage"]["partial"],
        1
    );
}
#[test]
fn incoming_byte_clipping_keeps_order_and_scope() {
    for modern in [false, true] {
        let mut result = fixture(50, false, 0);
        for (index, item) in result.calls.iter_mut().enumerate() {
            item.callee_text = format!("{index:02}{}", "t".repeat(1000));
        }
        let envelope = project(result, modern).unwrap();
        let items = envelope["data"]["callers"].as_array().unwrap();
        assert!(!items.is_empty());
        assert!(items.len() < 50);
        assert_eq!(envelope["truncationReason"], "response_bytes");
        assert_eq!(
            envelope["data"]["scopeCoverage"][3]["coverage"]["complete"],
            2
        );
        assert_eq!(envelope["data"]["documents"].as_array().unwrap().len(), 1);
        assert_eq!(envelope["data"]["coverage"].as_array().unwrap().len(), 1);
        for (index, item) in items.iter().enumerate() {
            assert_eq!(item["callId"], format!("cid:v1:{index}"));
            assert_eq!(
                item["calleeText"],
                format!("{index:02}{}", "t".repeat(1000))
            );
        }
        let frame = json!({"jsonrpc":"2.0","id":1,
            "result":crate::mcp::tools::result("trellis_incoming_calls",envelope,modern)});
        assert!(serde_json::to_vec(&frame).unwrap().len() < crate::mcp::wire::RESPONSE_BYTES);
    }
}
#[test]
fn incoming_exact_wire_budget_and_first_item_refusal() {
    for modern in [false, true] {
        let fits = |n| project(fixture(0, false, n), modern).is_some();
        let (mut low, mut high) = (0, crate::mcp::wire::RESPONSE_BYTES);
        while low + 1 < high {
            let mid = low + (high - low) / 2;
            if fits(mid) { low = mid } else { high = mid }
        }
        assert!(fits(low));
        assert!(!fits(high));
        let exact = project(fixture(0, false, low), modern).unwrap();
        let bytes = |envelope| {
            let frame = json!({"jsonrpc":"2.0","id":1,
                "result":crate::mcp::tools::result("trellis_incoming_calls",envelope,modern)});
            serde_json::to_vec(&frame).unwrap().len()
        };
        // #1684: the fit reserves the reference sidecar at worst-case counters, so the
        // emitted frame is that much smaller than the cap.
        let reserved = super::test_support::with_reserved_references(exact.clone());
        assert_eq!(bytes(reserved) + 1, crate::mcp::wire::RESPONSE_BYTES);
        assert!(bytes(exact) < crate::mcp::wire::RESPONSE_BYTES);
        assert!(project(fixture(1, false, low), modern).is_none());
        let mut result = fixture(1, false, 0);
        result.calls[0].callee_text = "x".repeat(crate::mcp::wire::RESPONSE_BYTES);
        assert!(project(result, modern).is_none());
    }
}

fn project_compact(result: McpIncomingWithLines, compact: bool) -> Value {
    incoming(
        &json!(1),
        result,
        &crate::store::McpSemantic::syntax_only(crate::graph_query::NO_PRODUCER_NOTE, 0),
        &Default::default(),
        compact,
        std::path::Path::new("/workspace"),
        false,
        true,
    )
    .unwrap()
    .unwrap()
}

fn scope_languages(envelope: &Value) -> Vec<&str> {
    envelope["data"]["scopeCoverage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["language"].as_str().unwrap())
        .collect()
}

/// #944: compact `scopeCoverage` leaves out the languages with no native tuple in the
/// searched scope and keeps the searched language's row, even when it counts nothing; full
/// keeps all five. A partial searched scope is still reported, in the row, the warning and
/// `partial`, and an empty answer stays partial.
#[test]
fn compact_incoming_scope_drops_only_zero_tuple_languages() {
    for (scope, compact_languages) in [
        // The searched JavaScript scope only, as the store counts it.
        (
            [[0; 5], [0; 5], [0; 5], [2, 1, 1, 0, 4], [0; 5]],
            &["javascript"][..],
        ),
        // A searched scope counting nothing still lists its own language.
        ([[0; 5]; 5], &["javascript"][..]),
        // A language with any tuple is never dropped.
        (
            [[0; 5], [0, 0, 0, 0, 1], [0; 5], [2, 1, 1, 0, 4], [0; 5]],
            &["rust", "javascript"][..],
        ),
    ] {
        for calls in [0, 1] {
            let mut result = fixture(calls, false, 0);
            result.scope = scope;
            let full = project_compact(result, false);
            let mut result = fixture(calls, false, 0);
            result.scope = scope;
            let compact = project_compact(result, true);
            assert_eq!(
                scope_languages(&full),
                ["java", "rust", "python", "javascript", "typescript"]
            );
            assert_eq!(scope_languages(&compact), compact_languages);
            for row in compact["data"]["scopeCoverage"].as_array().unwrap() {
                let at = LANGUAGES
                    .iter()
                    .position(|l| *l == row["language"])
                    .unwrap();
                assert_eq!(*row, full["data"]["scopeCoverage"][at]);
            }
            for field in [
                "warnings",
                "partial",
                "truncated",
                "truncationReason",
                "semanticStatus",
            ] {
                assert_eq!(compact[field], full[field], "{field}");
            }
            assert_eq!(compact["data"]["callers"].as_array().unwrap().len(), calls);
            assert_eq!(compact["data"]["match"], full["data"]["match"]);
        }
    }
    let mut result = fixture(0, false, 0);
    result.scope[3] = [2, 1, 1, 0, 4];
    result.unmeasured = crate::store::unmeasured::Unmeasured {
        textual: None,
        documents: 1,
        samples: vec![crate::store::unmeasured::UnmeasuredPlace {
            path: "src/a.js".into(),
            line: 2,
        }],
    };
    let empty = project_compact(result, true);
    assert_eq!(empty["partial"], true);
    assert_eq!(empty["warnings"][0]["code"], "coverageIncomplete");
    assert_eq!(
        empty["data"]["completeness"]["gaps"],
        // #1795: an answer read without gap causes counts its gap documents as `include`.
        json!([{"path":"src/a.js","line":2,"cause":"include"}])
    );
    assert_eq!(empty["data"]["scopeCoverage"][0]["coverage"]["partial"], 1);
}

/// #1700: compact callers are Explore's slim rows (#1672): the site, the caller's key and
/// the binding outcome, with the values every row shares once in `data.defaults`.
#[test]
fn compact_incoming_callers_are_slim_rows() {
    let full = project_compact(fixture(2, false, 0), false);
    let compact = project_compact(fixture(2, false, 0), true);
    let defaults = &compact["data"]["defaults"];
    for (index, (full, compact)) in full["data"]["callers"]
        .as_array()
        .unwrap()
        .iter()
        .zip(compact["data"]["callers"].as_array().unwrap())
        .enumerate()
    {
        // #1790: only the first row carries the answer's status, never hoisted to defaults.
        let mut compact = compact.clone();
        let list = compact.as_object_mut().unwrap().remove("list");
        assert_eq!(list.is_some(), index == 0, "{compact}");
        // Without a stable key, the caller is named by its syntax ID.
        assert_eq!(
            compact,
            json!({"path":"a.js","line":full["lines"]["start"],
                "callerLookupKey":full["ownerSyntaxId"],"bindingMatch":full["bindingMatch"]})
        );
        for field in ["callerRole", "calleeText", "disposition", "boundaryReason"] {
            assert_eq!(defaults[field], full[field], "{field}");
        }
    }
    assert_eq!(defaults["evidenceTier"], "syntax");
    assert_eq!(defaults["freshness"], "fresh");
    assert!(compact["data"].get("documents").is_none());
    assert!(full["data"]["documents"].is_array() && full["data"].get("defaults").is_none());
}

/// #1638 fixture: `Target` in `defs/target.rs` and a same-name `Target` in `defs/other.rs`.
/// The callers rank `excluded/first.rs` (bound to other), then `src/a_keep.rs` (here),
/// `src/b_else.rs` (other), `src/c_keep.rs`, `src/d_else.rs`, `src/e_keep.rs`,
/// `src/f_else.rs`. An unrelated native publication then makes every binding possibly
/// stale, so #724 proves none bound elsewhere: the `_keep` callers point here and the others
/// point elsewhere.
mod points_elsewhere {
    use super::*;
    use crate::store::mcp_read::explore_semantic_tests::{PRODUCER, PublishedFixture};

    pub(super) fn fixture() -> PublishedFixture {
        let mut fixture = PublishedFixture::new(
            &[
                ("defs/target.rs", "fn Target() {}\n"),
                ("defs/other.rs", "fn Target() {}\n"),
                ("excluded/first.rs", "fn Outside() { Target(); }\n"),
                ("src/a_keep.rs", "fn A() { Target(); }\n"),
                ("src/b_else.rs", "fn B() { Target(); }\n"),
                ("src/c_keep.rs", "fn C() { Target(); }\n"),
                ("src/d_else.rs", "fn D() { Target(); }\n"),
                ("src/e_keep.rs", "fn E() { Target(); }\n"),
                ("src/f_else.rs", "fn F() { Target(); }\n"),
            ],
            &[
                ("excluded/first.rs", "defs/other.rs"),
                ("src/a_keep.rs", "defs/target.rs"),
                ("src/b_else.rs", "defs/other.rs"),
                ("src/c_keep.rs", "defs/target.rs"),
                ("src/d_else.rs", "defs/other.rs"),
                ("src/e_keep.rs", "defs/target.rs"),
                ("src/f_else.rs", "defs/other.rs"),
            ],
        );
        fixture.advance_native();
        fixture
    }

    /// The standalone tool's store read and projection at `limit`.
    pub(super) fn page(fixture: &PublishedFixture, limit: usize, include: bool) -> Value {
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let found = read
            .mcp_incoming_excluding_bound_elsewhere(
                &root.syntax_id,
                0,
                limit,
                Some(fixture.pin),
                Some(PRODUCER),
                include,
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
            false,
            std::path::Path::new("/workspace"),
            false,
            true,
        )
        .unwrap()
        .unwrap();
        super::super::size_tests::assert_catalog_valid("trellis_incoming_calls", &[&page]);
        page
    }

    pub(super) fn callers(page: &Value) -> Vec<(String, String)> {
        page["data"]["callers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|caller| {
                let path = &page["data"]["documents"][caller["doc"].as_u64().unwrap() as usize]
                    ["document"]["path"];
                (
                    path.as_str().unwrap().to_owned(),
                    caller["bindingMatch"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    pub(super) fn listed(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(path, tag)| ((*path).to_owned(), (*tag).to_owned()))
            .collect()
    }
}

/// #1638 (owner ruling 2026-12-10): by default the `pointsElsewhere` callers are left out,
/// counted in `pointsElsewhereOmitted` and in `bindingMatches.pointsElsewhere`; no caller is
/// proven bound elsewhere, so `boundElsewhereOmitted` stays absent.
#[test]
fn incoming_omits_points_elsewhere_callers_by_default() {
    use points_elsewhere::*;
    let fixture = fixture();
    let page = page(&fixture, 50, false);
    assert_eq!(
        callers(&page),
        listed(&[
            ("src/a_keep.rs", "pointsHere"),
            ("src/c_keep.rs", "pointsHere"),
            ("src/e_keep.rs", "pointsHere"),
        ]),
        "{page}"
    );
    assert_eq!(page["data"]["pointsElsewhereOmitted"], 4, "{page}");
    assert!(
        page["data"].get("boundElsewhereOmitted").is_none(),
        "{page}"
    );
    assert_eq!(
        page["data"]["bindingMatches"],
        json!({"boundHere":0,"pointsHere":3,"pointsElsewhere":4,"noTarget":0})
    );
    assert_eq!(page["truncated"], false, "{page}");
}

/// #1638: `includeElsewhere:true` restores the #994 listing: every name match not proven
/// bound elsewhere, labelled, with no omission count.
#[test]
fn incoming_include_elsewhere_restores_every_labelled_caller() {
    use points_elsewhere::*;
    let fixture = fixture();
    let page = page(&fixture, 50, true);
    assert_eq!(
        callers(&page),
        listed(&[
            ("excluded/first.rs", "pointsElsewhere"),
            ("src/a_keep.rs", "pointsHere"),
            ("src/b_else.rs", "pointsElsewhere"),
            ("src/c_keep.rs", "pointsHere"),
            ("src/d_else.rs", "pointsElsewhere"),
            ("src/e_keep.rs", "pointsHere"),
            ("src/f_else.rs", "pointsElsewhere"),
        ]),
        "{page}"
    );
    assert!(
        page["data"].get("pointsElsewhereOmitted").is_none(),
        "{page}"
    );
    assert_eq!(
        page["data"]["bindingMatches"],
        json!({"boundHere":0,"pointsHere":3,"pointsElsewhere":4,"noTarget":0})
    );
}

/// #1638: `limit` pages the filtered list. A page is full whenever enough callers remain,
/// a left-out caller never makes a page look truncated, and the count covers the ranked
/// callers scanned through the first kept caller beyond `limit`.
#[test]
fn incoming_pages_the_filtered_callers() {
    use points_elsewhere::*;
    let fixture = fixture();
    for (limit, kept, omitted, truncated) in [
        (1, &["src/a_keep.rs"][..], 2, true),
        (2, &["src/a_keep.rs", "src/c_keep.rs"][..], 3, true),
        (
            3,
            &["src/a_keep.rs", "src/c_keep.rs", "src/e_keep.rs"][..],
            4,
            false,
        ),
    ] {
        let page = page(&fixture, limit, false);
        let rows: Vec<_> = kept.iter().map(|path| (*path, "pointsHere")).collect();
        assert_eq!(callers(&page), listed(&rows), "{page}");
        assert_eq!(page["data"]["pointsElsewhereOmitted"], omitted, "{page}");
        assert_eq!(page["data"]["bindingMatches"]["pointsElsewhere"], omitted);
        assert_eq!(page["truncated"], truncated, "{page}");
        let reason = if truncated {
            json!("limit")
        } else {
            Value::Null
        };
        assert_eq!(page["truncationReason"], reason, "{page}");
    }
    // The opt-in pages the unfiltered list: two rows, more remain.
    let page = page(&fixture, 2, true);
    assert_eq!(
        callers(&page),
        listed(&[
            ("excluded/first.rs", "pointsElsewhere"),
            ("src/a_keep.rs", "pointsHere"),
        ]),
        "{page}"
    );
    assert_eq!(page["truncationReason"], "limit", "{page}");
}

/// #1638: `trellis_explore`'s callers section reads the same scan (`mcp_native_incoming`)
/// and projection, so it leaves the same callers out and reports the same counts per page.
#[test]
fn explore_callers_share_the_points_elsewhere_default() {
    use crate::mcp::projection::native::{IncomingOmitted, RetainedRows, incoming_rows};
    use points_elsewhere::*;
    let fixture = fixture();
    let read = fixture.store.evidence_response().unwrap();
    let root = fixture.declaration("defs/target.rs", "Target");
    let facts = read
        .mcp_native_incoming(&root.syntax_id, Some(fixture.pin), None, None, &mut || {
            Ok(())
        })
        .unwrap()
        .unwrap();
    let paths: Vec<_> = facts
        .relation
        .calls
        .iter()
        .map(|call| call.call.document.path.as_str())
        .collect();
    assert_eq!(paths, ["src/a_keep.rs", "src/c_keep.rs", "src/e_keep.rs"]);
    assert_eq!(facts.elsewhere_before, [1, 2, 3, 4]);
    assert_eq!(facts.excluded_before, [0, 0, 0, 0]);
    let semantic = read
        .mcp_native_call_semantics(
            None,
            &root.document,
            facts.relation.calls.iter().map(|call| &call.call),
            facts
                .relation
                .calls
                .iter()
                .map(|call| call.call.document.as_ref()),
            &mut || Ok(()),
        )
        .unwrap();
    // The second one-caller page: the standalone tool's counts at the same position.
    let (offset, limit) = (1, 1);
    let projected = incoming_rows(
        &facts.relation,
        &semantic,
        &Default::default(),
        RetainedRows {
            range: offset..offset + limit,
            compact: false,
            local_closure: true,
            producer_calls: 0,
            paging: None,
        },
        IncomingOmitted {
            bound_elsewhere: facts.bound_elsewhere_omitted(offset, limit),
            points_elsewhere: facts.points_elsewhere_omitted(offset, limit),
            points_elsewhere_unproven: 0,
        },
    )
    .unwrap();
    assert_eq!(projected.data["pointsElsewhereOmitted"], 3);
    assert!(projected.data.get("boundElsewhereOmitted").is_none());
    assert_eq!(
        projected.data["bindingMatches"],
        json!({"boundHere":0,"pointsHere":1,"pointsElsewhere":3,"noTarget":0})
    );
    assert_eq!(projected.data["callers"][0]["bindingMatch"], "pointsHere");
    assert_eq!(
        page(&fixture, 2, false)["data"]["pointsElsewhereOmitted"],
        projected.data["pointsElsewhereOmitted"]
    );
}

/// #1638: callers whose binding names an external symbol are left out by a keyed read of
/// their binding rows, not the per-call reader. In test-support builds the scan checks each
/// such caller against the per-call reader (`BindingMatch::of` is `pointsElsewhere`, not bound
/// elsewhere) and fails on any disagreement, so this also pins the two paths together. A fresh
/// internal binding elsewhere still goes through the reader and counts as bound elsewhere.
#[cfg(feature = "test-support")]
#[test]
fn incoming_external_callers_are_omitted_by_the_keyed_read() {
    use crate::store::EvidenceResponse;
    use crate::store::mcp_read::explore_semantic_tests::PublishedFixture;
    use points_elsewhere::{callers, listed, page};
    let fixture = PublishedFixture::new(
        &[
            ("defs/target.rs", "fn Target() {}\n"),
            ("defs/other.rs", "fn Target() {}\n"),
            ("src/a_keep.rs", "fn A() { Target(); }\n"),
            ("src/b_ext.rs", "fn B() { Target(); }\n"),
            ("src/c_other.rs", "fn C() { Target(); }\n"),
            ("src/d_ext.rs", "fn D() { Target(); }\n"),
            ("src/e_keep.rs", "fn E() { Target(); }\n"),
        ],
        &[
            ("src/a_keep.rs", "defs/target.rs"),
            (
                "src/b_ext.rs",
                "external:rust-analyzer cargo std 1.0.0 Target().",
            ),
            ("src/c_other.rs", "defs/other.rs"),
            (
                "src/d_ext.rs",
                "external:rust-analyzer cargo std 1.0.0 Target().",
            ),
            ("src/e_keep.rs", "defs/target.rs"),
        ],
    );
    EvidenceResponse::take_incoming_external_fast_for_tests();
    let default = page(&fixture, 50, false);
    assert_eq!(EvidenceResponse::take_incoming_external_fast_for_tests(), 2);
    assert_eq!(
        callers(&default),
        listed(&[
            ("src/a_keep.rs", "boundHere"),
            ("src/e_keep.rs", "boundHere")
        ]),
        "{default}"
    );
    assert_eq!(default["data"]["pointsElsewhereOmitted"], 2, "{default}");
    assert_eq!(default["data"]["boundElsewhereOmitted"], 1, "{default}");
    assert_eq!(
        default["data"]["bindingMatches"],
        json!({"boundHere":2,"pointsHere":0,"pointsElsewhere":2,"noTarget":0})
    );
    // The opt-in reads every caller through the per-call reader and lists the same two as
    // `pointsElsewhere`: the keyed read left out exactly those.
    let listed_all = page(&fixture, 50, true);
    assert_eq!(EvidenceResponse::take_incoming_external_fast_for_tests(), 0);
    assert_eq!(
        callers(&listed_all),
        listed(&[
            ("src/a_keep.rs", "boundHere"),
            ("src/b_ext.rs", "pointsElsewhere"),
            ("src/d_ext.rs", "pointsElsewhere"),
            ("src/e_keep.rs", "boundHere"),
        ]),
        "{listed_all}"
    );
    assert_eq!(
        listed_all["data"]["boundElsewhereOmitted"], 1,
        "{listed_all}"
    );
    // Paging over the filtered list is unchanged: one caller; the scan passes both external
    // callers and the bound-elsewhere one, then stops at the next kept caller.
    let first = page(&fixture, 1, false);
    assert_eq!(
        callers(&first),
        listed(&[("src/a_keep.rs", "boundHere")]),
        "{first}"
    );
    assert_eq!(first["truncationReason"], "limit", "{first}");
    assert_eq!(first["data"]["pointsElsewhereOmitted"], 2, "{first}");
    assert_eq!(first["data"]["boundElsewhereOmitted"], 1, "{first}");
}
