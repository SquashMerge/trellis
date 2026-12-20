#![cfg(feature = "test-support")]
//! #1740: a call list's `page` repeats its answer's completeness, so a code-mode projection
//! that keeps `page` (or a graph's `result`) and drops the rest still tells a complete answer
//! from a partial one. The fixture is #1672's (see `explore_row_bytes`): `call_disposition`
//! has 60 bound callers, `classify_all` 50 bound callees, and `fan_in` calls `lookup_window`
//! at 50 sites.
use crate::explore_catalog::Session;
use crate::explore_row_bytes::checkout;
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Map, Value, json};
use trellis::mcp::catalog::ToolSet;

const CALLEE: &str = "src/call_selection.rs::call_disposition";
const CALLER: &str = "src/call_selection.rs::classify_all";
const HUB_CALLEE: &str = "src/call_selection.rs::lookup_window";

/// The fields of `completeness` that `page` repeats.
const PAGE_FIELDS: [&str; 5] = [
    "status",
    "truncated",
    "boundSites",
    "unprovenSites",
    "gapDocuments",
];

/// A page's completeness equals its answer's, field by field: the mirror never disagrees.
pub(crate) fn assert_page_mirrors(page: &Value, completeness: &Value) {
    let expected: Map<String, Value> = PAGE_FIELDS
        .iter()
        .map(|field| {
            let value = completeness.get(*field).unwrap_or_else(|| {
                panic!("completeness lacks {field}: {completeness}");
            });
            ((*field).to_owned(), value.clone())
        })
        .collect();
    assert_eq!(page["completeness"], Value::Object(expected), "{page}");
}

/// An Explore callers or callees section's cursor, its page without the completeness, after
/// checking that the page repeats the section's completeness.
pub(crate) fn section_cursor(section: &Value) -> Value {
    let native = &section["meta"]["native"];
    let completeness = if native["incoming"].is_object() {
        &native["incoming"]["completeness"]
    } else {
        &native["outgoing"]["completeness"]
    };
    assert_page_mirrors(&section["page"], completeness);
    let mut cursor = section["page"].clone();
    cursor.as_object_mut().unwrap().remove("completeness");
    cursor
}

fn ask(session: &mut Session, tool: &str, arguments: Value) -> Value {
    let answer = session.ask(tool, arguments);
    assert!(answer.get("error").is_none(), "{answer}");
    validate_structured_content(&[json!({"name":tool,"structuredContent":answer})]);
    answer
}

/// What an agent's `return {page: r.data.page}` keeps of a call list, after checking that its
/// page mirrors the answer's completeness and that the envelope's `partial` agrees.
fn standalone_page(answer: &Value) -> Value {
    let data = &answer["data"];
    assert_page_mirrors(&data["page"], &data["completeness"]);
    assert_eq!(
        answer["partial"],
        data["completeness"]["status"] == "partial",
        "{answer}"
    );
    json!({"page":data["page"]})["page"].clone()
}

/// What `sections.map(s => ({aspect: s.aspect, page: s.page}))` keeps of one Explore
/// section, after checking that its page mirrors the section's completeness.
fn section_page(answer: &Value, aspect: &str, direction: &str) -> Value {
    let section = answer["data"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["aspect"] == aspect)
        .unwrap_or_else(|| panic!("no {aspect} section: {answer}"));
    assert_page_mirrors(
        &section["page"],
        &section["meta"]["native"][direction]["completeness"],
    );
    json!({"aspect":section["aspect"],"page":section["page"]})["page"].clone()
}

/// The kept page's status and cut.
fn status(page: &Value) -> (Value, Value) {
    (
        page["completeness"]["status"].clone(),
        page["completeness"]["truncated"].clone(),
    )
}

fn partial_cut() -> (Value, Value) {
    (json!("partial"), json!(true))
}

fn complete() -> (Value, Value) {
    (json!("complete"), json!(false))
}

/// Every page of a call list, following `page.nextCall` from `first`: each page but the last
/// keeps `partial` and its cut in `page`, and the last, read at the first page's basis, keeps
/// `complete` and the whole relation's count.
fn standalone_pages(session: &mut Session, tool: &str, first: Value, whole: u64) {
    let mut arguments = first;
    for _ in 0..whole {
        let answer = ask(session, tool, arguments);
        let page = standalone_page(&answer);
        match page.get("nextCall") {
            Some(call) => {
                assert_eq!(status(&page), partial_cut(), "{page}");
                arguments = call["arguments"].clone();
            }
            None => {
                assert_eq!(status(&page), complete(), "{page}");
                assert_eq!(
                    (
                        &page["completeness"]["boundSites"],
                        &page["completeness"]["unprovenSites"],
                        &page["completeness"]["gapDocuments"]
                    ),
                    (&json!(whole), &json!(0), &json!(0)),
                    "{page}"
                );
                return;
            }
        }
    }
    panic!("{tool} paging does not end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_completeness_incoming_calls_keep_partial_and_complete_in_page() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::All);
    for compact in [false, true] {
        standalone_pages(
            &mut session,
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50,"offset":0,
                "compact":compact}),
            60,
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_completeness_outgoing_calls_keep_partial_and_complete_in_page() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::All);
    for compact in [false, true] {
        standalone_pages(
            &mut session,
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"lookupKey":CALLER,"limit":20,"offset":0,
                "compact":compact}),
            50,
        );
    }
}

/// Every page of one Explore section, from offset 0: each page but the last keeps `partial`
/// and its cut in `page`, and the last keeps `complete` and the whole relation's count.
fn section_pages(session: &mut Session, arguments: Value, direction: &str, whole: u64) {
    let aspect = arguments["aspects"][0].as_str().unwrap().to_owned();
    let mut arguments = arguments;
    for _ in 0..whole {
        let answer = session.explore(arguments.clone());
        assert!(answer.get("error").is_none(), "{answer}");
        let page = section_page(&answer, &aspect, direction);
        if page["nextOffset"].is_null() {
            assert_eq!(status(&page), complete(), "{arguments}: {page}");
            assert_eq!(page["completeness"]["boundSites"], whole, "{page}");
            return;
        }
        assert_eq!(status(&page), partial_cut(), "{arguments}: {page}");
        arguments["offset"] = page["nextOffset"].clone();
    }
    panic!("{aspect} paging does not end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_completeness_explore_sections_keep_partial_and_complete_in_page() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Explore);
    for detail in ["compact", "full"] {
        // Callers: sixty bound sites, so a fifty-row page is cut and its last page is whole.
        section_pages(
            &mut session,
            json!({"schemaVersion":1,"target":CALLEE,"aspects":["callers"],"limit":50,
                "detail":detail}),
            "incoming",
            60,
        );
        // Callees: fifty bound calls, cut at the default limit.
        section_pages(
            &mut session,
            json!({"schemaVersion":1,"target":CALLER,"aspects":["callees"],"detail":detail}),
            "outgoing",
            50,
        );
    }
    // A section without a call relation has no completeness to repeat.
    let declaration = session.explore(json!({"schemaVersion":1,"target":CALLEE,
        "aspects":["declaration"]}));
    let section = &declaration["data"]["sections"][0];
    assert_eq!(section["aspect"], "declaration", "{declaration}");
    assert!(section["page"].get("completeness").is_none(), "{section}");
}

/// A call graph has no `page`; the `result` that projections keep carries `partial` (#1687),
/// which follows the answer's completeness.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_completeness_call_graph_result_keeps_partial_and_complete() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::All);
    // Sixty callers overrun eight nodes; one caller's fifty sites fit a hundred calls, in a
    // compact answer (a full one is cut by its response bytes).
    for compact in [false, true] {
        for (key, partial) in [(CALLEE, true), (HUB_CALLEE, !compact)] {
            let answer = ask(
                &mut session,
                "trellis_call_graph",
                json!({"schemaVersion":1,"lookupKey":key,"direction":"callers","depth":1,
                    "maxNodes":8,"maxCalls":100,"compact":compact}),
            );
            let completeness = &answer["data"]["completeness"];
            assert_eq!(
                completeness["status"] == "partial",
                partial,
                "{key}: {completeness}"
            );
            let kept = json!({"result":answer["data"]["result"]});
            assert_eq!(kept["result"]["partial"], partial, "{key}: {kept}");
            assert_eq!(answer["partial"], partial, "{key}");
        }
    }
}
