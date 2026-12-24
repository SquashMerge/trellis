use super::*;
use crate::mcp::wire::RESPONSE_BYTES;
use crate::search_embed::Backend;
use crate::search_model::{LexicalState, SearchIndexState};
use crate::store::unmeasured::Unmeasured;

const COMPLETE: [[u64; 5]; 5] = [[0; 5], [0; 5], [0; 5], [3, 3, 0, 0, 0], [0; 5]];

fn index() -> SearchIndexStatus {
    SearchIndexStatus {
        state: SearchIndexState::Partial,
        model_id: Some("a".repeat(64)),
        model_name: Some("model".into()),
        backend: Some(Backend::Cpu),
        declarations: 3,
        embedded: 1,
        lexical: LexicalState::Complete,
    }
}

fn found(names: &[String], has_more: bool) -> McpFindWithLines {
    let hits: Vec<_> = names
        .iter()
        .map(|name| (name.clone(), "source-set:v1:test", "a.js".to_owned()))
        .collect();
    super::test_support::fixture(&hits, COMPLETE, has_more)
}

fn answer(page: &Page<'_>, modern: bool) -> Value {
    super::page(
        &json!("search"),
        page,
        &Default::default(),
        std::path::Path::new("/workspace"),
        false,
        modern,
    )
    .unwrap()
    .unwrap()
}

fn ranked(names: &[String], exact: ExactTier) -> Page<'static> {
    Page {
        mode: "auto",
        found: found(names, exact.more || exact.stopped),
        matched_by: (0..names.len())
            .map(|at| vec![if at < exact.rows { "name" } else { "lexical" }])
            .collect(),
        evidence: Evidence::Ranked(index(), Some(exact)),
    }
}

const ALL: ExactTier = ExactTier {
    rows: 0,
    more: false,
    stopped: false,
};

fn bytes(envelope: &Value, modern: bool) -> usize {
    line_bytes_of(NAME, &json!("search"), envelope, modern)
}

/// Rows that carry 5,000-byte names: about a dozen fit, and the prefix is the longest one.
#[test]
fn a_byte_clip_keeps_the_longest_prefix_and_marks_a_cut_exact_tier() {
    let names: Vec<String> = (0..20).map(|_| "n".repeat(5_000)).collect();
    for modern in [false, true] {
        let clipped = answer(&ranked(&names, ExactTier { rows: 20, ..ALL }), modern);
        let fitted = clipped["data"]["hits"].as_array().unwrap().len();
        assert!((1..20).contains(&fitted), "{fitted}");
        assert!(bytes(&clipped, modern) <= RESPONSE_BYTES);
        let longer = envelope(
            &json!("search"),
            &ranked(&names, ExactTier { rows: 20, ..ALL }),
            fitted + 1,
            &Default::default(),
            std::path::Path::new("/workspace"),
            false,
        )
        .unwrap();
        assert!(bytes(&longer, modern) > RESPONSE_BYTES);
        assert_eq!(clipped["data"]["exactName"]["status"], "more");
        assert_eq!(clipped["truncated"], true);
        assert_eq!(clipped["partial"], true);
        assert_eq!(clipped["truncationReason"], "response_bytes");

        // A cut below the tier leaves it whole; a stopped scan stays unknown.
        let below = answer(&ranked(&names, ExactTier { rows: 2, ..ALL }), modern);
        assert_eq!(below["data"]["exactName"]["status"], "all");
        assert_eq!(below["truncationReason"], "response_bytes");
        let stopped = ExactTier {
            rows: 20,
            more: true,
            stopped: true,
        };
        let unknown = answer(&ranked(&names, stopped), modern);
        assert_eq!(unknown["data"]["exactName"]["status"], "unknown");
        assert_eq!(unknown["truncationReason"], "response_bytes");
    }
}

#[test]
fn an_oversized_first_hit_leaves_an_honest_empty_answer() {
    let names = ["n".repeat(RESPONSE_BYTES)];
    let auto = answer(&ranked(&names, ExactTier { rows: 1, ..ALL }), true);
    assert_eq!(auto["data"]["hits"], json!([]));
    assert_eq!(auto["data"]["exactName"]["status"], "more");
    let unmeasured = Unmeasured::default();
    let name = answer(
        &Page {
            mode: "name",
            found: found(&names, false),
            matched_by: vec![vec!["name"]],
            evidence: Evidence::Name(&unmeasured),
        },
        true,
    );
    assert_eq!(name["data"]["hits"], json!([]));
    assert_eq!(name["data"]["completeness"]["status"], "partial");
    for answer in [auto, name] {
        assert_eq!(answer["truncated"], true);
        assert_eq!(answer["partial"], true);
        assert_eq!(answer["truncationReason"], "response_bytes");
    }
}

#[test]
fn rows_hoist_shared_values_and_keep_null_names_and_lines() {
    let names: Vec<String> = ["one", "two"].map(str::to_owned).to_vec();
    let mut page = ranked(&names, ExactTier { rows: 1, ..ALL });
    page.found.symbols[1].symbol.declaration.name = None;
    page.found.symbols[1].source.lines = None;
    page.found.symbols[1].source.stable_lookup_key = Some("a.js::two".into());
    let answer = answer(&page, true);
    assert_eq!(
        answer["data"]["defaults"],
        json!({"kind":"symbol","symbolKind":"function","role":"production","path":"a.js"})
    );
    assert_eq!(
        answer["data"]["hits"],
        json!([
            {"target":"sid:0","name":"one","line":1,"rank":1,"matchedBy":["name"]},
            {"target":"sid:1","label":"a.js::two","name":null,"line":null,"rank":2,
                "matchedBy":["lexical"]},
        ])
    );
    // The model's identity stays with the classic tool.
    assert_eq!(
        answer["data"]["searchIndex"],
        json!({"state":"partial","declarations":3,"embedded":1,"lexical":"complete",
            "unavailableReason":null})
    );
}

/// The same rows fit a longer prefix here than in the classic tool, whose own frame binds it.
#[test]
fn compact_rows_fit_at_least_the_classic_prefix() {
    let names: Vec<String> = (0..50).map(|_| "n".repeat(1_500)).collect();
    let unmeasured = Unmeasured::default();
    let here = answer(
        &Page {
            mode: "name",
            found: found(&names, false),
            matched_by: vec![vec!["name"]; 50],
            evidence: Evidence::Name(&unmeasured),
        },
        true,
    );
    let classic = super::super::find(
        &json!("search"),
        found(&names, false),
        &unmeasured,
        &Default::default(),
        std::path::Path::new("/workspace"),
        false,
        true,
        false,
    )
    .unwrap()
    .unwrap();
    let hits = here["data"]["hits"].as_array().unwrap().len();
    let symbols = classic["data"]["symbols"].as_array().unwrap().len();
    assert!(hits > symbols && symbols > 0, "{hits} {symbols}");
    for truncated in [&here, &classic] {
        assert_eq!(truncated["truncationReason"], "response_bytes");
    }
}
