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

fn exact(names: &[String], more: bool, stopped: bool) -> Page<'static> {
    Page {
        mode: "auto",
        found: found(names, more || stopped),
        keyed: vec![false; names.len()],
        evidence: Evidence::Exact(ExactRows {
            more,
            stopped,
            code: Vec::new(),
        }),
    }
}

fn ranked(names: &[String], exact_name: Option<&'static str>) -> Page<'static> {
    Page {
        mode: "auto",
        found: found(names, exact_name == Some("unknown")),
        keyed: vec![false; names.len()],
        evidence: Evidence::Ranked(RankedRows {
            index: index(),
            matched_by: vec![vec!["lexical"]; names.len()],
            exact_name,
        }),
    }
}

fn bytes(envelope: &Value, modern: bool) -> usize {
    line_bytes_of(NAME, &json!("search"), envelope, modern)
}

/// Rows that carry 5,000-byte names: about a dozen fit, and the prefix is the longest one.
#[test]
fn a_byte_clip_keeps_the_longest_prefix_and_marks_the_cut_matches() {
    let names: Vec<String> = (0..20).map(|_| "n".repeat(5_000)).collect();
    for modern in [false, true] {
        let clipped = answer(&exact(&names, false, false), modern);
        let fitted = clipped["data"]["hits"].as_array().unwrap().len();
        assert!((1..20).contains(&fitted), "{fitted}");
        assert!(bytes(&clipped, modern) <= RESPONSE_BYTES);
        let longer = envelope(
            &json!("search"),
            &exact(&names, false, false),
            fitted + 1,
            &Default::default(),
            std::path::Path::new("/workspace"),
            false,
        )
        .unwrap();
        assert!(bytes(&longer, modern) > RESPONSE_BYTES);
        assert_eq!(clipped["data"]["exactName"], json!({"status":"more"}));
        assert_eq!(clipped["truncated"], true);
        assert_eq!(clipped["partial"], true);
        assert_eq!(clipped["truncationReason"], "response_bytes");

        // A stopped scan stays unknown, and a cut ranking says nothing about exact matches.
        let unknown = answer(&exact(&names, true, true), modern);
        assert_eq!(unknown["data"]["exactName"]["status"], "unknown");
        assert_eq!(unknown["truncationReason"], "response_bytes");
        let none = answer(&ranked(&names, Some("none")), modern);
        assert_eq!(none["data"]["exactName"]["status"], "none");
        assert_eq!(none["truncationReason"], "response_bytes");
    }
}

#[test]
fn an_oversized_first_hit_leaves_an_honest_empty_answer() {
    let names = ["n".repeat(RESPONSE_BYTES)];
    let auto = answer(&exact(&names, false, false), true);
    assert_eq!(auto["data"]["hits"], json!([]));
    assert_eq!(auto["data"]["exactName"]["status"], "more");
    let unmeasured = Unmeasured::default();
    let name = answer(
        &Page {
            mode: "name",
            found: found(&names, false),
            keyed: vec![false],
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
fn ranked_rows_hoist_shared_values_and_keep_null_names_and_lines() {
    let names: Vec<String> = ["one", "two"].map(str::to_owned).to_vec();
    let mut page = ranked(&names, None);
    page.found.symbols[1].symbol.declaration.name = None;
    page.found.symbols[1].source.lines = None;
    page.found.symbols[1].source.stable_lookup_key = Some("a.js::two".into());
    let answer = answer(&page, true);
    let data = &answer["data"];
    assert_eq!(
        data["defaults"],
        json!({"symbolKind":"function","role":"production"})
    );
    assert_eq!(
        data["hits"],
        json!([
            {"target":"sid:0","path":"a.js","name":"one","line":1,"matchedBy":["lexical"]},
            {"target":"sid:1","label":"a.js::two","path":"a.js","name":null,"line":null,
                "matchedBy":["lexical"]},
        ])
    );
    assert_eq!(data["note"], NOTE);
    assert!(data.get("exactName").is_none());
    // The model's identity is status's.
    assert_eq!(
        data["searchIndex"],
        json!({"state":"partial","declarations":3,"embedded":1,"lexical":"complete",
            "unavailableReason":null})
    );
}

/// #2103: a key that names its declaration alone is the target, and the row leaves out the
/// path and the name only if the key spells exactly them.
#[test]
fn a_unique_key_is_the_target_and_spells_what_the_row_leaves_out() {
    for (key, path, name, left_out) in [
        ("a.js::A::one", "a.js", Some("one"), json!({})),
        (
            "a::b.js::one",
            "a::b.js",
            Some("one"),
            json!({"path":"a::b.js"}),
        ),
        ("a.js::x::y", "a.js", Some("x::y"), json!({"name":"x::y"})),
        ("a.js::one", "a.js", None, json!({"name":null})),
    ] {
        let mut page = exact(&["one".to_owned()], false, false);
        page.keyed = vec![true];
        let symbol = &mut page.found.symbols[0];
        let mut document = (*symbol.symbol.declaration.document).clone();
        document.path = path.into();
        symbol.symbol.declaration.document = document.into();
        symbol.symbol.declaration.name = name.map(Into::into);
        symbol.source.stable_lookup_key = Some(key.into());
        let mut expected =
            json!({"target":key,"symbolKind":"function","role":"production","line":1});
        for (field, value) in left_out.as_object().unwrap() {
            expected[field] = value.clone();
        }
        let answer = answer(&page, true);
        assert_eq!(answer["data"]["hits"], json!([expected]), "{key}");
        assert_eq!(answer["data"]["note"], EXACT_NOTE);
        assert!(answer["data"].get("searchIndex").is_none());
    }
}

/// #2103: each exact row carries its own code, `endLine` only with a line, and `codeCut` only
/// when something is missing. The code counts toward the frame.
#[test]
fn exact_rows_show_their_first_lines() {
    let names: Vec<String> = ["one", "two"].map(str::to_owned).to_vec();
    let mut page = exact(&names, false, false);
    page.found.symbols[1].source.lines = None;
    page.evidence = Evidence::Exact(ExactRows {
        more: false,
        stopped: false,
        code: vec![
            McpCode {
                text: Some("one\n".into()),
                cut: false,
            },
            McpCode {
                text: None,
                cut: true,
            },
        ],
    });
    let shown = answer(&page, true);
    assert_eq!(
        shown["data"]["hits"],
        json!([
            {"target":"sid:0","path":"a.js","name":"one","line":1,"endLine":1,"code":"one\n"},
            {"target":"sid:1","path":"a.js","name":"two","line":null,"codeCut":true},
        ])
    );
    assert_eq!(
        (&shown["partial"], &shown["truncated"]),
        (&json!(false), &json!(false))
    );
    let Evidence::Exact(rows) = &mut page.evidence else {
        unreachable!()
    };
    rows.code[1].text = Some("x".repeat(RESPONSE_BYTES));
    let clipped = answer(&page, true);
    assert_eq!(clipped["data"]["hits"].as_array().unwrap().len(), 1);
    assert_eq!(clipped["data"]["hits"][0]["code"], "one\n");
    assert_eq!(clipped["data"]["exactName"]["status"], "more");
    assert_eq!(clipped["truncationReason"], "response_bytes");
}
