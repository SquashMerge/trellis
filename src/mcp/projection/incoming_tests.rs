use super::test_support::{incoming, owner, required_call, with_lines};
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
            &fixture(1, false, 0),
            &crate::store::McpSemantic::syntax_only(crate::graph_query::NO_PRODUCER_NOTE, 0),
            tiers,
        )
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
        unmeasured: Default::default(),
    }
}
fn project(result: McpIncomingWithLines) -> Value {
    incoming(
        &result,
        &crate::store::McpSemantic::syntax_only(crate::graph_query::NO_PRODUCER_NOTE, 0),
        &Default::default(),
    )
}
#[test]
fn incoming_empty_and_required_item_closed_shape() {
    let empty = project(fixture(0, false, 0));
    let data = &empty["data"];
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
    let full = project(fixture(1, false, 0));
    let caller = &full["data"]["callers"][0];
    assert_eq!(caller.as_object().unwrap().len(), 21);
    assert_eq!(caller["callerRole"], "production");
    assert_eq!(caller["callerDisplayKey"], "a.js#Owner");
    assert_eq!(caller["calleeText"], "Target");
    assert_eq!(caller["binding"], Value::Null);
    assert_eq!(caller["matchedBy"], "name");
    assert_eq!(full["partial"], true);
    assert_eq!(full["data"]["documents"].as_array().unwrap().len(), 1);
    assert_eq!(caller["doc"], 0);
    assert_eq!(full["warnings"].as_array().unwrap().len(), 1);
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
    let envelope = project(result);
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
    let mut result = fixture(1, false, 0);
    result.scope[4] = [1, 1, 0, 0, 0];
    let envelope = project(result);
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
#[test]
fn incoming_scope_and_page_cut_are_independent_of_emitted_calls() {
    let mut result = fixture(2, false, 0);
    result.scope[3] = [2, 1, 1, 0, 4];
    result.calls[0].caller.role = crate::native_evidence::DeclarationRole::Test;
    // The page holds the first of the two retained calls.
    let page = native::incoming_rows(
        &result,
        &crate::store::McpSemantic::syntax_only(crate::graph_query::NO_PRODUCER_NOTE, 0),
        &Default::default(),
        native::RetainedRows {
            range: 0..1,
            producer_calls: 0,
            section: None,
        },
        Default::default(),
    )
    .unwrap();
    // #1674: a partial scope tuple whose unmeasured source holds no site does not label the
    // answer; the cut list does.
    assert_eq!(page.labels["warnings"][0]["code"], "syntaxOnly");
    assert_eq!(page.labels["partial"], true);
    assert_eq!(page.labels["truncationReason"], "limit");
    assert_eq!(page.data["completeness"]["truncated"], true);
    assert_eq!(page.data["callers"].as_array().unwrap().len(), 1);
    assert_eq!(page.data["callers"][0]["callerRole"], "test");
    assert_eq!(page.data["scopeCoverage"][3]["coverage"]["partial"], 1);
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

    /// The section page of the first `limit` callers.
    pub(super) fn page(fixture: &PublishedFixture, limit: usize) -> Value {
        let read = fixture.store.evidence_response().unwrap();
        let root = fixture.declaration("defs/target.rs", "Target");
        let mut facts = read
            .mcp_native_incoming(
                &root.syntax_id,
                Some(fixture.pin),
                Some(PRODUCER),
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        let semantic = read
            .mcp_native_incoming_semantics(&mut facts, &mut || Ok(()))
            .unwrap();
        let page = native::incoming_rows(
            &facts.relation,
            &semantic,
            &Default::default(),
            native::RetainedRows {
                range: 0..limit.min(facts.relation.calls.len()),
                producer_calls: 0,
                section: None,
            },
            native::IncomingOmitted {
                bound_elsewhere: facts.bound_elsewhere_omitted(0, limit),
                points_elsewhere: facts.points_elsewhere_omitted(0, limit),
            },
        )
        .unwrap();
        let mut answer = page.labels;
        answer["data"] = page.data;
        answer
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

/// #1783: a caller whose binding points elsewhere without proof is listed and tagged, and no
/// omission is counted.
#[test]
fn callers_that_point_elsewhere_without_proof_are_listed() {
    use points_elsewhere::*;
    // The fixture's bindings are possibly stale, so none proves another target.
    let fixture = fixture();
    let whole = page(&fixture, 50);
    assert_eq!(
        callers(&whole),
        listed(&[
            ("excluded/first.rs", "pointsElsewhere"),
            ("src/a_keep.rs", "pointsHere"),
            ("src/b_else.rs", "pointsElsewhere"),
            ("src/c_keep.rs", "pointsHere"),
            ("src/d_else.rs", "pointsElsewhere"),
            ("src/e_keep.rs", "pointsHere"),
            ("src/f_else.rs", "pointsElsewhere"),
        ]),
        "{whole}"
    );
    assert_eq!(
        whole["data"]["bindingMatches"],
        json!({"boundHere":0,"pointsHere":3,"pointsElsewhere":4,"noTarget":0})
    );
    assert_eq!(whole["truncated"], false, "{whole}");
    let first = page(&fixture, 2);
    assert_eq!(callers(&first), callers(&whole)[..2]);
    assert_eq!(first["truncationReason"], "limit", "{first}");
    for page in [&whole, &first] {
        for field in ["pointsElsewhereOmitted", "boundElsewhereOmitted"] {
            assert!(page["data"].get(field).is_none(), "{page}");
        }
    }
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
    let default = page(&fixture, 50);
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
    // Paging over the filtered list is unchanged: one caller; the scan passes both external
    // callers and the bound-elsewhere one, then stops at the next kept caller.
    let first = page(&fixture, 1);
    assert_eq!(
        callers(&first),
        listed(&[("src/a_keep.rs", "boundHere")]),
        "{first}"
    );
    assert_eq!(first["truncationReason"], "limit", "{first}");
    assert_eq!(first["data"]["pointsElsewhereOmitted"], 2, "{first}");
    assert_eq!(first["data"]["boundElsewhereOmitted"], 1, "{first}");
}
