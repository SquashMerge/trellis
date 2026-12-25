#![cfg(feature = "test-support")]
//! #1790: a list's status rides on its first row, so a code-mode projection that keeps only
//! rows (`data.callers`, `sections[0].rows`, `rows.map(x => x.row)`, `rows.slice(0, 2)`) and
//! drops the rest still tells a complete answer from a partial one. `page` is a cursor only,
//! and for the same retained rows every answer is smaller than its pre-#1740 shape. The
//! fixture is #1672's (see `explore_row_bytes`): `call_disposition` has 60 bound callers,
//! `classify_all` 50 bound callees, and `fan_in` calls `lookup_window` at 50 sites.
use crate::explore_catalog::Session;
use crate::explore_row_bytes::checkout;
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use trellis::mcp::catalog::ToolSet;

const CALLEE: &str = "src/call_selection.rs::call_disposition";
const CALLER: &str = "src/call_selection.rs::classify_all";
const HUB_CALLEE: &str = "src/call_selection.rs::lookup_window";

/// The fixed sentences the notes ended with before #1790, by the first of their `limits`.
const SENTENCES: [(&str, &str); 3] = [
    (
        "aliases",
        "Not seen by a name match: aliases, function values, re-exports, dynamic dispatch, implicit calls, procedural macros.",
    ),
    (
        "functionValues",
        "Not seen: dynamic dispatch targets, implicit calls, procedural macro output.",
    ),
    (
        "structuralConventions",
        "Structural conventions are not compiler resolution; see limitations.",
    ),
];

/// The marker a summary gives its list's first row: a native call list's is scoped.
pub(crate) fn marker(completeness: &Value, native_calls: bool) -> Value {
    let mut marker = json!({"status":completeness["status"],
        "gapDocuments":completeness["gapDocuments"]});
    if native_calls {
        marker["scope"] = json!("nativeCalls");
    }
    assert!(
        marker["status"].is_string() && marker["gapDocuments"].is_u64(),
        "{completeness}"
    );
    marker
}

/// Each row of `rows` carries exactly the marker `expected` names for its index, or none.
fn assert_rows_marked(
    rows: &[Value],
    expected: &BTreeMap<usize, Value>,
    at: impl Fn(&Value) -> &Value,
) {
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(
            at(row).get("list"),
            expected.get(&index),
            "row {index}: {row}"
        );
    }
}

/// A standalone call list: its first native call carries the answer's scoped status, no
/// other row and no producer reference carries one, and `page` is a cursor only.
pub(crate) fn assert_call_list_marked(answer: &Value) {
    let data = &answer["data"];
    let field = if data.get("callers").is_some() {
        "callers"
    } else {
        "calls"
    };
    let rows = data[field].as_array().unwrap();
    let mut expected = BTreeMap::new();
    if !rows.is_empty() {
        expected.insert(0, marker(&data["completeness"], true));
    }
    assert_rows_marked(rows, &expected, |row| row);
    for item in data["references"]["items"].as_array().into_iter().flatten() {
        assert!(item.get("list").is_none(), "{item}");
    }
    if let Some(page) = data.get("page") {
        assert!(page.get("completeness").is_none(), "{page}");
    }
}

/// Which rows of an Explore section carry which marker: the first native call, from the
/// direction's summary; the first row of each reference view, from that view's header; the
/// first observed user, from the users header.
fn section_markers(section: &Value) -> BTreeMap<usize, Value> {
    let rows = &crate::explore_catalog::typed_rows(section);
    let meta = &section["meta"];
    // A compact header is its completeness (#1852).
    let header = |view: &str| {
        let header = &meta["references"][view];
        header.get("completeness").unwrap_or(header)
    };
    let mut expected = BTreeMap::new();
    let mut first = |matches: &dyn Fn(&Value) -> bool, marker: Value| {
        if let Some(index) = rows.iter().position(matches) {
            expected.insert(index, marker);
        }
    };
    let summary = crate::explore_catalog::completeness(section);
    if summary.is_object() {
        first(
            &|row| row["type"] == "incoming_call" || row["type"] == "outgoing_call",
            marker(summary, true),
        );
    }
    for view in ["out", "in"] {
        let summary = header(view);
        if summary.is_object() {
            first(
                &|row| {
                    row["type"]
                        .as_str()
                        .is_some_and(|tag| tag.starts_with("reference_"))
                        && row["row"]["view"] == view
                },
                marker(summary, false),
            );
        }
    }
    let summary = header("users");
    if summary.is_object() {
        first(
            &|row| row["type"] == "observed_user",
            marker(summary, false),
        );
    }
    expected
}

/// An Explore section's rows carry exactly their relations' markers.
pub(crate) fn assert_section_marked(section: &Value) {
    let rows = section["rows"].as_array().unwrap();
    assert_rows_marked(rows, &section_markers(section), |row| &row["row"]);
    assert!(section["page"].get("completeness").is_none(), "{section}");
}

/// An Explore section's cursor, after checking its rows' markers.
pub(crate) fn section_cursor(section: &Value) -> Value {
    assert_section_marked(section);
    section["page"].clone()
}

/// A `trellis_references` page: the first row of each non-empty paged array carries the
/// answer's status; a grouped page's package descriptors are not paged and carry none.
pub(crate) fn assert_references_marked(answer: &Value) {
    let data = &answer["data"];
    let grouped = data["groupBy"] != "file";
    for field in [
        "modules",
        "externalPackages",
        "production",
        "tests",
        "unresolved",
        "groups",
    ] {
        let rows = data[field].as_array().unwrap();
        let mut expected = BTreeMap::new();
        if !rows.is_empty() && !(grouped && field == "externalPackages") {
            expected.insert(0, marker(&data["completeness"], false));
        }
        assert_rows_marked(rows, &expected, |row| row);
    }
    assert!(data["page"].get("completeness").is_none(), "{data}");
}

fn bytes(value: &Value) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

/// The same answer, with the same retained rows, in its pre-#1740 shape: no markers, and
/// every completeness note ends with its fixed sentence again. The page had no copy before
/// #1740, and has none now.
fn pre_1740(answer: &Value) -> (Value, usize) {
    fn walk(value: &mut Value, headers: &mut usize) {
        match value {
            Value::Object(object) => {
                if object
                    .get("list")
                    .is_some_and(|list| list.get("gapDocuments").is_some())
                {
                    object.remove("list");
                }
                let restored = object
                    .get("note")
                    .and_then(Value::as_str)
                    .zip(
                        object
                            .get("limits")
                            .and_then(|limits| limits.get(0))
                            .and_then(Value::as_str),
                    )
                    .and_then(|(note, first)| {
                        SENTENCES
                            .iter()
                            .find(|(code, _)| *code == first)
                            .map(|(_, sentence)| format!("{note} {sentence}"))
                    });
                if let Some(note) = restored {
                    object.insert("note".into(), json!(note));
                    *headers += 1;
                }
                object.values_mut().for_each(|child| walk(child, headers));
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, headers)),
            _ => {}
        }
    }
    let mut before = answer.clone();
    let mut headers = 0;
    walk(&mut before, &mut headers);
    (before, headers)
}

/// For the same retained rows, the answer is no larger than its pre-#1740 shape, and smaller
/// when it carries any completeness.
pub(crate) fn assert_smaller_than_pre_1740(answer: &Value) {
    let (before, headers) = pre_1740(answer);
    if headers == 0 {
        assert_eq!(bytes(answer), bytes(&before), "{answer}");
    } else {
        assert!(
            bytes(answer) < bytes(&before),
            "{} >= {}: {answer}",
            bytes(answer),
            bytes(&before)
        );
    }
}

fn ask(session: &mut Session, tool: &str, arguments: Value) -> Value {
    let answer = session.ask(tool, arguments);
    assert!(answer.get("error").is_none(), "{answer}");
    validate_structured_content(&[json!({"name":tool,"structuredContent":answer})]);
    answer
}

/// What `return r.data.callers` (or `.calls`), and its `.slice(0, 2)`, keep of a call list:
/// the first row's `list.status`.
fn rows_only_status(answer: &Value, field: &str) -> Value {
    let rows = answer["data"][field].clone();
    let head: Vec<Value> = rows.as_array().unwrap().iter().take(2).cloned().collect();
    assert_eq!(rows[0]["list"], head[0]["list"], "{rows}");
    rows[0]["list"]["status"].clone()
}

/// Every page of a call list, following `page.nextCall` from `first`: each page's first row
/// keeps `partial` until the last page, read at the first page's basis, which keeps
/// `complete`.
fn standalone_pages(session: &mut Session, tool: &str, first: Value, whole: u64) {
    let field = if tool == "trellis_incoming_calls" {
        "callers"
    } else {
        "calls"
    };
    let mut arguments = first;
    for _ in 0..whole {
        let answer = ask(session, tool, arguments.clone());
        assert_call_list_marked(&answer);
        assert_smaller_than_pre_1740(&answer);
        let status = rows_only_status(&answer, field);
        assert_eq!(
            answer["partial"],
            status == "partial",
            "{arguments}: {answer}"
        );
        match answer["data"]["page"].get("nextCall") {
            Some(call) => {
                assert_eq!(status, "partial", "{arguments}");
                arguments = call["arguments"].clone();
            }
            None => {
                assert_eq!(status, "complete", "{arguments}: {answer}");
                assert_eq!(answer["data"]["completeness"]["boundSites"], whole);
                return;
            }
        }
    }
    panic!("{tool} paging does not end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_status_call_lists_keep_partial_and_complete_on_their_first_row() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
    for compact in [false, true] {
        standalone_pages(
            &mut session,
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50,"offset":0,
                "compact":compact}),
            60,
        );
        standalone_pages(
            &mut session,
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"lookupKey":CALLER,"limit":20,"offset":0,
                "compact":compact}),
            50,
        );
    }
}

/// What the benchmark's Explore projections keep of one section's rows: `s.rows`,
/// `s.rows.map(x => x.row)` and `s.rows.slice(0, 2)` all keep the first native call's
/// `list.status`.
fn section_rows_status(section: &Value) -> Value {
    let rows = section["rows"].as_array().unwrap();
    let unwrapped: Vec<Value> = rows.iter().map(|row| row["row"].clone()).collect();
    let head: Vec<Value> = rows.iter().take(2).cloned().collect();
    assert_eq!(unwrapped[0]["list"], head[0]["row"]["list"], "{section}");
    unwrapped[0]["list"]["status"].clone()
}

/// Every page of one Explore section, from offset 0: each page's first native call keeps
/// `partial` until the last page, which keeps `complete`.
fn section_pages(session: &mut Session, arguments: Value, whole: u64) {
    let aspect = arguments["aspects"][0].as_str().unwrap().to_owned();
    let mut arguments = arguments;
    for _ in 0..whole {
        let answer = session.explore(arguments.clone());
        assert!(answer.get("error").is_none(), "{answer}");
        if arguments["detail"] == "full" {
            assert_smaller_than_pre_1740(&answer);
        }
        let section = crate::explore_catalog::section(&answer, &aspect);
        let page = section_cursor(section);
        let status = section_rows_status(section);
        if page["nextOffset"].is_null() {
            assert_eq!(status, "complete", "{arguments}: {section}");
            return;
        }
        assert_eq!(status, "partial", "{arguments}: {section}");
        arguments["offset"] = page["nextOffset"].clone();
        // #1783: the last page proves the whole relation only at the first page's basis.
        arguments["expectedBasis"] = answer["basis"].clone();
    }
    panic!("{aspect} paging does not end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_status_explore_sections_keep_partial_and_complete_on_their_first_row() {
    let checkout = checkout().await;
    let mut session = checkout.paused_session(ToolSet::Default).await;
    for detail in ["compact", "full"] {
        // Callers: sixty bound sites, so a fifty-row page is cut and its last page is whole.
        section_pages(
            &mut session,
            json!({"schemaVersion":1,"target":CALLEE,"aspects":["callers"],"limit":50,
                "detail":detail}),
            60,
        );
        // Callees: fifty bound calls, cut at the default limit.
        section_pages(
            &mut session,
            json!({"schemaVersion":1,"target":CALLER,"aspects":["callees"],"detail":detail}),
            50,
        );
        // One call with several sections: each marks its own rows, and the call is smaller
        // than its pre-#1740 shape.
        let answer = session.explore(json!({"schemaVersion":1,"target":CALLEE,
            "aspects":["declaration","callers","callees"],"detail":detail}));
        assert!(answer.get("error").is_none(), "{answer}");
        if detail == "full" {
            assert_smaller_than_pre_1740(&answer);
        }
        for section in answer["data"]["sections"].as_array().unwrap() {
            assert_section_marked(section);
            if section["aspect"] == "declaration" {
                assert!(section_markers(section).is_empty(), "{section}");
            }
        }
    }
}

/// A call graph carries no marker: its `result` keeps `partial` (#1687), which follows the
/// answer's completeness, and its note no longer repeats the limits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_status_call_graph_carries_no_marker() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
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
            assert!(
                completeness["note"].as_str().unwrap().ends_with('.')
                    && !completeness["note"].as_str().unwrap().contains("Not seen"),
                "{completeness}"
            );
            assert_eq!(answer["data"]["result"]["partial"], partial, "{key}");
            assert_eq!(answer["partial"], partial, "{key}");
            assert!(
                !answer["data"]["result"].to_string().contains("\"list\""),
                "{answer}"
            );
        }
    }
}
