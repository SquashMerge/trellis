#![cfg(feature = "test-support")]
//! #1690 slice 4: a call rust-analyzer resolved inside a macro is listed with the native calls
//! as producer evidence, with its place and caller, and never as a native call.
use crate::explore_catalog::{Checkout, Session, completeness, expanded_rows, typed_rows};
use crate::graph_query_store::{MacroLine, ReferenceCheckout};
use crate::reference_paging::{ask, follow_handoff};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trellis::mcp::catalog::ToolSet;

/// In-macro uses of `target` inside `caller`: the first [`CALLS`] are calls.
const USES: u16 = 5;
const CALLS: u16 = 3;

struct Published {
    checkout: Checkout,
    caller: String,
    target: String,
    entry: String,
}

async fn published(calls: u16) -> Published {
    published_with(true, calls).await
}

async fn published_with(native_call: bool, calls: u16) -> Published {
    published_from(ReferenceCheckout::publish_expanded(
        native_call,
        USES,
        calls,
    ))
    .await
}

async fn published_from(checkout: ReferenceCheckout) -> Published {
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        caller,
        target,
        entry,
    } = checkout;
    Published {
        checkout: Checkout::published(temp, identity, topology).await,
        caller,
        target,
        entry,
    }
}

fn list(tool: &str) -> &'static str {
    if tool == "trellis_incoming_calls" {
        "callers"
    } else {
        "calls"
    }
}

fn producer_calls(rows: &Value) -> Vec<&Value> {
    rows.as_array()
        .unwrap()
        .iter()
        .filter(|row| row["evidenceTier"] == "producer")
        .collect()
}

/// Each call is listed once, after the native call and before the other uses, with what an
/// agent needs to open it and to ask about its caller.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn producer_calls_follow_the_native_calls_with_their_place_and_caller() {
    let world = published(CALLS).await;
    let mut session = world.checkout.session(ToolSet::Default);
    for (tool, root) in [
        ("trellis_incoming_calls", &world.target),
        ("trellis_outgoing_calls", &world.caller),
    ] {
        let compact = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"compact":true}),
        );
        let data = &compact["data"];
        let rows = &data[list(tool)];
        assert_eq!(rows.as_array().unwrap().len(), 1 + usize::from(CALLS));
        assert_ne!(rows[0]["evidenceTier"], "producer", "{rows}");
        for (index, row) in rows.as_array().unwrap()[1..].iter().enumerate() {
            let mut expected = json!({"path":"src/lib.rs","sourceSetId":row["sourceSetId"],
                "language":"rust","line":4 + index,"calleeText":"target",
                "evidenceTier":"producer","use":"call","freshness":"fresh",
                "origin":"trellisRun",
                "inMacro":true,
                "expansion":{"origin":"source","trigger":"macroInvocation"}});
            if tool == "trellis_incoming_calls" {
                expected["callerLookupKey"] = json!("src/lib.rs::caller");
                expected["callerRole"] = json!("production");
            } else {
                expected["target"] = json!({"kind":"internal","syntaxId":world.target,
                    "path":"src/endpoint.rs","sourceSetId":row["sourceSetId"],
                    "language":"rust"});
            }
            assert_eq!(row, &expected);
        }
        assert_eq!(data["producerCalls"], json!({"total":CALLS,"omitted":0}));
        let references = &data["references"];
        assert_eq!(references["total"], USES - CALLS);
        for row in references["items"].as_array().unwrap() {
            assert_eq!(row["use"], "reference", "{row}");
        }

        let full = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root}),
        );
        let data = &full["data"];
        let calls = producer_calls(&data[list(tool)]);
        assert_eq!(calls.len(), usize::from(CALLS));
        for (index, row) in calls.iter().enumerate() {
            assert_eq!(
                row["lines"],
                json!({"start":4 + index,"end":4 + index}),
                "{row}"
            );
            let (range, trigger) = (&row["range"], &row["expansion"]["trigger"]["range"]);
            assert!(
                trigger["start"].as_u64() < range["start"].as_u64()
                    && range["end"].as_u64() < trigger["end"].as_u64(),
                "{row}"
            );
            assert_eq!(row["ownerSyntaxId"], world.caller, "{row}");
            assert_eq!(row["targetSyntaxId"], world.target, "{row}");
            for native in ["callId", "ordinal", "binding", "bindingMatch"] {
                assert!(row.get(native).is_none(), "{native}: {row}");
            }
        }
        let used: BTreeSet<_> = calls
            .iter()
            .map(|row| &row["provenanceId"])
            .map(text)
            .collect();
        let proofs: BTreeSet<_> = data["producerCalls"]["provenance"]
            .as_array()
            .unwrap()
            .iter()
            .map(|proof| text(&proof["id"]))
            .collect();
        assert_eq!(used, proofs, "each call's proof is in its own closure");
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

/// Producer evidence proves nothing about the unmeasured source: every native count, the
/// status and the gaps are those of the same import without call-ness. The one candidate that
/// is a listed call says so; a use that is no call leaves its candidate unmarked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn producer_calls_change_no_completeness_and_mark_their_own_candidate() {
    let arguments = |root: &str| json!({"schemaVersion":1,"symbolId":root,"compact":true});
    let mut answers = Vec::new();
    for calls in [0, CALLS] {
        let world = published(calls).await;
        let mut session = world.checkout.session(ToolSet::Default);
        let incoming = ask(
            &mut session,
            "trellis_incoming_calls",
            arguments(&world.target),
        );
        let outgoing = ask(
            &mut session,
            "trellis_outgoing_calls",
            arguments(&world.caller),
        );
        let described = ask(
            &mut session,
            "trellis_workspace_describe",
            json!({"schemaVersion":1}),
        );
        let sites = described["data"]["languages"][1]["semantic"]["sites"].clone();
        assert_eq!(sites["producerCalls"], calls, "{sites}");
        answers.push((incoming, outgoing, sites));
    }
    let candidates = |answer: &Value| answer["data"]["completeness"]["gapCandidates"].clone();
    let (before, after) = (candidates(&answers[0].0), candidates(&answers[1].0));
    let marked = json!({"path":"src/lib.rs","line":4,"cause":"name","region":"macro",
        "unverified":true,"producerCall":true});
    assert_eq!(after, json!([marked]));
    let mut unmarked = marked;
    unmarked.as_object_mut().unwrap().remove("producerCall");
    assert_eq!(before, json!([unmarked]));
    let (without, with) = answers.split_at_mut(1);
    let (without, with) = (&without[0], &mut with[0]);
    with.0["data"]["completeness"]["gapCandidates"] = before;
    // The note alone adds that the producer calls are there, outside every count.
    for (old, new) in [(&without.0, &mut with.0), (&without.1, &mut with.1)] {
        let note = |answer: &Value| text(&answer["data"]["completeness"]["note"]).to_owned();
        let old = note(old);
        assert_eq!(note(new), format!("{}{LISTED}", old.trim_end_matches('.')));
        new["data"]["completeness"]["note"] = json!(old);
    }
    assert_eq!(
        without.0["data"]["completeness"],
        with.0["data"]["completeness"]
    );
    assert_eq!(
        without.0["data"]["bindingMatches"],
        with.0["data"]["bindingMatches"]
    );
    assert_eq!(
        without.1["data"]["completeness"],
        with.1["data"]["completeness"]
    );
    for field in ["bound", "unresolved", "noEvidence", "opaqueSkips"] {
        assert_eq!(without.2[field], with.2[field], "{field}");
    }
}

/// How an answer's note points to its producer calls, which its native counts leave out.
const LISTED: &str = "; 3 producer calls also listed, not counted.";

/// A declaration called only inside macros has no native caller. Its answer must not read as
/// "no callers", in either detail or in Explore: the callers are there, the status is
/// partial, and the note says that the zero counts leave them out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_with_only_producer_callers_does_not_read_as_no_callers() {
    let world = published_with(false, CALLS).await;
    let mut session = world.checkout.session(ToolSet::Default);
    let mut explore = world.checkout.session(ToolSet::Explore);
    let check = |completeness: &Value, relation: &str, short: bool| {
        assert_eq!(
            completeness["status"], "partial",
            "{relation}: {completeness}"
        );
        assert_eq!(completeness["boundSites"], 0, "{relation}: {completeness}");
        assert_eq!(
            completeness["unprovenSites"], 0,
            "{relation}: {completeness}"
        );
        // A compact Explore answer has no note (#1852).
        if short {
            assert!(completeness.get("note").is_none(), "{completeness}");
            return;
        }
        let note = text(&completeness["note"]);
        assert!(note.ends_with(LISTED), "{relation}: {note}");
        assert!(!note.starts_with("All"), "{relation}: {note}");
        if relation == "callers" {
            assert_eq!(
                note,
                format!("Unmeasured code spells the name in 1 document (gapCandidates){LISTED}")
            );
        }
    };
    for (relation, tool, root, target) in [
        (
            "callers",
            "trellis_incoming_calls",
            &world.target,
            "src/endpoint.rs::target",
        ),
        (
            "callees",
            "trellis_outgoing_calls",
            &world.caller,
            "src/lib.rs::caller",
        ),
    ] {
        for compact in [true, false] {
            let answer = ask(
                &mut session,
                tool,
                json!({"schemaVersion":1,"symbolId":root,"compact":compact}),
            );
            let data = &answer["data"];
            assert_eq!(
                producer_calls(&data[relation_rows(relation)]).len(),
                usize::from(CALLS)
            );
            assert_eq!(
                data[relation_rows(relation)].as_array().unwrap().len(),
                usize::from(CALLS),
                "no native row"
            );
            assert_marked(
                &producer_calls(&data[relation_rows(relation)]),
                &data["completeness"],
            );
            check(&data["completeness"], relation, false);
            let answer = explore.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":target,"aspects":[relation],
                "detail":if compact {"compact"} else {"full"}}));
            let section = &answer["data"]["sections"][0];
            let rows = typed_rows(section);
            assert_eq!(rows[0]["type"], "producerCalls", "{section}");
            let listed: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "producerCalls")
                .map(|row| &row["row"])
                .collect();
            assert_marked(&listed, completeness(section));
            check(completeness(section), relation, compact);
        }
    }
}

fn relation_rows(relation: &str) -> &'static str {
    if relation == "callers" {
        "callers"
    } else {
        "calls"
    }
}

/// #1790: a page's first call row, native or producer, carries the native calls' status, once.
fn assert_marked(rows: &[&Value], completeness: &Value) {
    let marker = json!({"scope":"nativeCalls","status":completeness["status"],
        "gapDocuments":completeness["gapDocuments"]});
    for (index, row) in rows.iter().enumerate() {
        let expected = if index == 0 { &marker } else { &Value::Null };
        assert_eq!(&row["list"], expected, "{index}: {row}");
    }
}

/// #1790: rows alone still tell a partial answer, on every page: a page that starts past the
/// native rows marks its first producer call, and a page of references alone marks nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_page_marks_its_first_call_row_native_or_producer() {
    let world = published(CALLS).await;
    let mut session = world.checkout.session(ToolSet::Default);
    let mut explore = world.checkout.session(ToolSet::Explore);
    for (relation, tool, root, target) in [
        (
            "callers",
            "trellis_incoming_calls",
            &world.target,
            "src/endpoint.rs::target",
        ),
        (
            "callees",
            "trellis_outgoing_calls",
            &world.caller,
            "src/lib.rs::caller",
        ),
    ] {
        for compact in [true, false] {
            // One native call, then the producer calls, then the references.
            for (offset, calls) in [(0, 2), (1, 2), (3, 1), (4, 0)] {
                let answer = ask(
                    &mut session,
                    tool,
                    json!({"schemaVersion":1,"symbolId":root,"compact":compact,
                        "offset":offset,"limit":2}),
                );
                let data = &answer["data"];
                let rows: Vec<_> = data[list(tool)].as_array().unwrap().iter().collect();
                assert_eq!(rows.len(), calls, "{offset}: {data}");
                assert_marked(&rows, &data["completeness"]);
                for row in data["references"]["items"].as_array().unwrap() {
                    assert!(row.get("list").is_none(), "{row}");
                }

                let answer = explore.explore(json!({"schemaVersion":1,"kind":"symbol",
                    "target":target,"aspects":[relation],"offset":offset,"limit":2,
                    "detail":if compact {"compact"} else {"full"}}));
                let section = &answer["data"]["sections"][0];
                let rows = typed_rows(section);
                let (listed, others): (Vec<_>, Vec<_>) =
                    rows.iter().partition(|row| row["type"] != "references");
                let listed: Vec<_> = listed.into_iter().map(|row| &row["row"]).collect();
                assert_eq!(listed.len(), calls, "{offset}: {section}");
                assert_marked(&listed, completeness(section));
                for row in others {
                    assert!(row["row"].get("list").is_none(), "{row}");
                }
            }
        }
    }
}

/// Explore inserts typed `producerCalls` rows between the native and the reference rows, and
/// pages them with the section's one cursor; full rows keep their proofs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_sections_list_producer_calls_between_calls_and_references() {
    let world = published(CALLS).await;
    let mut standalone = world.checkout.session(ToolSet::Default);
    let mut session: Session = world.checkout.session(ToolSet::Explore);
    for (aspect, target, tool, root) in [
        (
            "callers",
            "src/endpoint.rs::target",
            "trellis_incoming_calls",
            &world.target,
        ),
        (
            "callees",
            "src/lib.rs::caller",
            "trellis_outgoing_calls",
            &world.caller,
        ),
    ] {
        for detail in ["compact", "full"] {
            let listed = ask(
                &mut standalone,
                tool,
                json!({"schemaVersion":1,"symbolId":root,"compact":detail == "compact"}),
            );
            let expected: Vec<Value> = producer_calls(&listed["data"][list(tool)])
                .into_iter()
                .cloned()
                .collect();
            for limit in [1_usize, 2, 50] {
                let mut rows = Vec::new();
                loop {
                    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                        "target":target,"aspects":[aspect],"detail":detail,"limit":limit,
                        "offset":rows.len()}));
                    assert!(answer.get("error").is_none(), "{answer}");
                    let section = &answer["data"]["sections"][0];
                    assert_eq!(section["page"]["total"], 1 + USES, "{section}");
                    let page = expanded_rows(section);
                    let proofs: BTreeSet<_> = section["meta"]["referenceProvenance"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|proof| text(&proof["id"]))
                        .collect();
                    let used: BTreeSet<_> = page
                        .iter()
                        .filter(|row| row["type"] == "producerCalls" || row["type"] == "references")
                        .filter_map(|row| row["row"]["provenanceId"].as_str())
                        .collect();
                    assert_eq!(used, proofs, "{section}");
                    rows.extend(page.iter().cloned());
                    if section["page"]["nextOffset"].is_null() {
                        break;
                    }
                }
                let types: Vec<_> = rows.iter().map(|row| text(&row["type"])).collect();
                assert_eq!(types[1..4], ["producerCalls"; 3], "{types:?}");
                assert_eq!(types[4..], ["references"; 2], "{types:?}");
                let calls: Vec<Value> = rows[1..4]
                    .iter()
                    .map(|row| {
                        // A page that starts at this row marks it (#1790).
                        let mut row = row["row"].clone();
                        row.as_object_mut().unwrap().remove("list");
                        row
                    })
                    .collect();
                if detail == "full" {
                    assert_eq!(calls, expected, "{aspect} {detail}");
                    continue;
                }
                // The tool's compact rows, without what an Explore page says once (#1852).
                for (row, tool) in calls.iter().zip(&expected) {
                    for (field, value) in tool.as_object().unwrap() {
                        let said = match field.as_str() {
                            // One source set; the caller's key starts with the path; quiet; or
                            // the same as `inMacro`.
                            "sourceSetId" | "language" | "freshness" | "expansion" => true,
                            "path" => aspect == "callers",
                            _ => false,
                        };
                        if field == "target" {
                            assert_eq!(row[field]["syntaxId"], value["syntaxId"], "{row}");
                        } else if !said {
                            assert_eq!(&row[field], value, "{field}: {row}");
                        }
                    }
                }
            }
        }
    }
}

/// #1700: a later page that holds native and producer rows counts only its own native calls,
/// unless it is a last page read at an `expectedBasis`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_counts_a_later_page_of_native_and_producer_rows() {
    // Before the bound native call, the macro's line has a native call that no producer bound.
    let world = published_from(ReferenceCheckout::publish_expanded_line(&MacroLine {
        text: "    passthrough!(target()); caller();\n",
        at: 17,
        from_body: false,
        callee: "target",
        name: "target",
    }))
    .await;
    let mut session = world.checkout.session(ToolSet::Explore);
    let mut page = |offset: usize, basis: Option<&Value>| {
        let mut args = json!({"schemaVersion":1,"kind":"symbol","target":"src/lib.rs::caller",
            "aspects":["callees"],"offset":offset});
        if let Some(basis) = basis {
            args["expectedBasis"] = basis.clone();
        }
        let answer = session.explore(args);
        assert!(answer.get("error").is_none(), "{answer}");
        answer
    };
    let types = |answer: &Value| -> Vec<String> {
        crate::explore_catalog::typed_rows(&answer["data"]["sections"][0])
            .iter()
            .map(|row| text(&row["type"]).to_owned())
            .collect()
    };
    let counts = |answer: &Value| {
        let completeness = crate::explore_catalog::completeness(&answer["data"]["sections"][0]);
        (
            completeness["boundSites"].as_u64().unwrap(),
            completeness["unprovenSites"].as_u64().unwrap(),
        )
    };
    let first = page(0, None);
    assert_eq!(
        types(&first),
        ["outgoing_call", "outgoing_call", "producerCalls"],
        "{first}"
    );
    assert_eq!(counts(&first), (1, 1), "{first}");
    let unpinned = page(1, None);
    assert_eq!(types(&unpinned), ["outgoing_call", "producerCalls"]);
    assert_eq!(counts(&unpinned), (1, 0), "{unpinned}");
    let pinned = page(1, Some(&first["basis"]));
    assert_eq!(types(&pinned), ["outgoing_call", "producerCalls"]);
    assert_eq!(counts(&pinned), (1, 1), "{pinned}");
}

/// #1852: a text-mode page cut among producer rows says so as any byte cut does, and the next
/// page starts at the first row it left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_text_page_cut_among_producer_rows_is_disclosed() {
    // The source of a long function leaves the callees little room.
    let world = published_from(ReferenceCheckout::publish_expanded(true, 260, 260)).await;
    let mut session = world.checkout.text_session();
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/lib.rs::caller","aspects":["callees","source"],"limit":50}));
    assert!(answer.get("error").is_none(), "{answer}");
    let bytes = serde_json::to_vec(&answer).unwrap().len();
    assert!(bytes <= 10_240, "{bytes}: {answer}");
    let section = &answer["data"]["sections"][0];
    let rows = typed_rows(section);
    assert!((2..50).contains(&rows.len()), "{}: {answer}", rows.len());
    assert_eq!(rows.last().unwrap()["type"], "producerCalls", "{answer}");
    assert_eq!(answer["truncated"], true, "{answer}");
    assert_eq!(answer["truncationReason"], "response_bytes", "{answer}");
    let next = section["page"]["nextOffset"].as_u64().unwrap();
    assert_eq!(next, rows.len() as u64, "{answer}");
    let omitted = answer["data"]["omitted"].as_array().unwrap();
    assert!(
        omitted.iter().any(|entry| entry["aspect"] == "callees"
            && entry["reason"] == "over_budget"
            && entry["offset"] == next),
        "{answer}"
    );
    let following = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/lib.rs::caller","aspects":["callees"],"offset":next,"limit":1,
        "expectedBasis":answer["basis"]}));
    let first = |answer: &Value, row: usize| {
        expanded_rows(&answer["data"]["sections"][0])[row]["row"]["line"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(
        first(&following, 0),
        first(&answer, rows.len() - 1) + 1,
        "{following}"
    );
}

/// A graph samples a subject's producer calls before its references and hands the same stream
/// off; its nodes and edges stay native.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_graph_samples_producer_calls_and_adds_no_edge_for_them() {
    let world = published(CALLS).await;
    let mut session = world.checkout.session(ToolSet::Default);
    for (direction, root) in [("callees", &world.entry), ("callers", &world.target)] {
        let answer = ask(
            &mut session,
            "trellis_call_graph",
            json!({"schemaVersion":1,"symbolId":root,"direction":direction,"depth":2}),
        );
        let data = &answer["data"];
        assert_eq!(data["producerCalls"]["total"], CALLS, "{data}");
        assert_eq!(data["references"]["total"], USES - CALLS, "{data}");
        let calls = data["producerCalls"]["items"].as_array().unwrap();
        assert_eq!(calls.len(), usize::from(CALLS));
        for call in calls {
            assert_eq!(call["use"], "call");
            assert_eq!(call["ownerSyntaxId"], world.caller);
        }
        assert_eq!(
            data["result"]["edges"].as_array().unwrap().len(),
            2,
            "entry calls caller, and caller calls target natively: {data}"
        );
        follow_handoff(&mut session, &answer);
    }
}

/// #1690 slice 5: a call that a macro's body makes is listed at the macro, which says where the
/// callee is written. The use the source does name keeps its own row, and no candidate is
/// marked, since no name in the source is this callee.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_generated_call_is_listed_at_its_macro_without_a_callee_text() {
    let world = published_from(ReferenceCheckout::publish_generated(USES, CALLS)).await;
    let mut session = world.checkout.session(ToolSet::Default);
    for (tool, root) in [
        ("trellis_incoming_calls", &world.target),
        ("trellis_outgoing_calls", &world.caller),
    ] {
        let compact = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"compact":true}),
        );
        let data = &compact["data"];
        let calls = producer_calls(&data[list(tool)]);
        assert_eq!(calls.len(), usize::from(CALLS), "{data}");
        for (index, row) in calls.iter().enumerate() {
            assert_eq!(row["line"], 4 + index, "{row}");
            assert_eq!(row["calleeText"], Value::Null, "{row}");
            assert_eq!(
                row["expansion"],
                json!({"origin":"definitionBody","trigger":"macroInvocation"})
            );
        }
        assert_eq!(data["references"]["total"], USES);
        if tool == "trellis_incoming_calls" {
            assert_eq!(calls[0]["callerLookupKey"], "src/lib.rs::caller");
            let candidates = &data["completeness"]["gapCandidates"];
            assert!(candidates[0].get("producerCall").is_none(), "{candidates}");
        }

        let full = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root}),
        );
        let data = &full["data"];
        for row in producer_calls(&data[list(tool)]) {
            assert_eq!(row["calleeText"], Value::Null, "{row}");
            let (range, trigger) = (&row["range"], &row["expansion"]["trigger"]["range"]);
            assert!(
                range["start"].as_u64() <= trigger["start"].as_u64()
                    && trigger["end"].as_u64() <= range["end"].as_u64(),
                "{row}"
            );
        }
        for proof in data["producerCalls"]["provenance"].as_array().unwrap() {
            assert!(proof.to_string().contains("generatedUse"), "{proof}");
        }
    }
}

/// The mark compares places, not text: a candidate is the producer's callee exactly when it is
/// the same written token, however the callee is spelled and whatever else is on its line. In
/// both tools and both details.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_candidate_is_marked_by_its_exact_place_on_the_line() {
    // The line before the callee, the callee and the rest, and whether the candidate is it.
    for (before, callee, after, marked) in [
        // The name earlier on the line: in a comment, in a longer identifier, in another call.
        ("passthrough!(/* target */ ", "target", "());", true),
        (
            "let _target_suffix = 0; passthrough!(",
            "target",
            "());",
            true,
        ),
        (
            "passthrough!(",
            "target",
            "()); passthrough!(target());",
            true,
        ),
        (
            "passthrough!(target()); passthrough!(",
            "target",
            "());",
            false,
        ),
        // The ways to write a callee other than as its bare name.
        ("passthrough!(", "r#target", "());", true),
        ("passthrough!(crate::endpoint::", "r#target", "());", true),
        ("passthrough!(", "target", "::<u8>());", true),
        ("passthrough!(crate::endpoint::", "target", "());", true),
        (
            "passthrough!(crate::endpoint /* target */ :: /* here */ ",
            "target",
            "());",
            true,
        ),
        ("passthrough!(value.", "target", "());", true),
        ("passthrough!(Self::", "target", "());", true),
        ("passthrough!(", "c\u{131}ble", "());", true),
        ("passthrough!(", "r#c\u{131}ble", "());", true),
    ] {
        let text = format!("    {before}{callee}{after}\n");
        let name = callee.trim_start_matches("r#");
        let world = published_from(ReferenceCheckout::publish_expanded_line(&MacroLine {
            from_body: false,
            text: &text,
            at: 4 + before.len() as i32,
            callee,
            name,
        }))
        .await;
        let mut session = world.checkout.session(ToolSet::Default);
        let mut explore = world.checkout.session(ToolSet::Explore);
        for compact in [true, false] {
            let listed = ask(
                &mut session,
                "trellis_incoming_calls",
                json!({"schemaVersion":1,"symbolId":world.target,"compact":compact}),
            );
            let explored = explore.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":format!("src/endpoint.rs::{name}"),"aspects":["callers"],
                "detail":if compact {"compact"} else {"full"}}));
            for answer in [&listed, &explored] {
                let candidates = gap_candidates(answer);
                assert_eq!(candidates.len(), 1, "{text}: {answer}");
                assert_eq!(candidates[0]["cause"], "name", "{text}: {answer}");
                assert_eq!(
                    candidates[0]["producerCall"] == true,
                    marked,
                    "{text}: {candidates:?}"
                );
            }
        }
    }
}

/// rust-analyzer resolves a call that an inactive `#[cfg]` takes out of a macro's argument or
/// body, and its sidecar doesn't say so (#1690). The row is listed, and it settles nothing: no
/// native call is added, the answer stays partial, and its place stays unverified.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_an_inactive_cfg_strips_is_listed_and_settles_nothing() {
    let before = "    passthrough!({ #[cfg(any())] { ";
    let text = format!("{before}target(); }} 0 }});\n");
    for from_body in [false, true] {
        let world = published_from(ReferenceCheckout::publish_expanded_line(&MacroLine {
            from_body,
            text: &text,
            at: before.len() as i32,
            callee: "target",
            name: "target",
        }))
        .await;
        let mut session = world.checkout.session(ToolSet::Default);
        let answer = ask(
            &mut session,
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"symbolId":world.target,"compact":true}),
        );
        let data = &answer["data"];
        assert_eq!(producer_calls(&data["callers"]).len(), 1, "{data}");
        assert_eq!(data["callers"].as_array().unwrap().len(), 2, "{data}");
        assert_eq!(data["completeness"]["status"], "partial", "{data}");
        let candidates = gap_candidates(&answer);
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0]["unverified"], true, "{candidates:?}");
        // Only a call written in the source can be the candidate.
        assert_eq!(candidates[0]["producerCall"] == true, !from_body);
    }
}

/// #1852: a producer call in a closure says so in both directions, and its caller is the
/// closure's nearest named function.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_producer_call_in_a_closure_names_the_function_around_it() {
    let before = "    let _ = || passthrough!(";
    let world = published_from(ReferenceCheckout::publish_expanded_line(&MacroLine {
        from_body: false,
        text: &format!("{before}target());\n"),
        at: before.len() as i32,
        callee: "target",
        name: "target",
    }))
    .await;
    let mut session = world.checkout.session(ToolSet::Default);
    let mut explore = world.checkout.session(ToolSet::Explore);
    for compact in [true, false] {
        for (tool, rows, key) in [
            (
                "trellis_incoming_calls",
                "callers",
                "src/endpoint.rs::target",
            ),
            ("trellis_outgoing_calls", "calls", "src/lib.rs::caller"),
        ] {
            let listed = ask(
                &mut session,
                tool,
                json!({"schemaVersion":1,"lookupKey":key,"compact":compact}),
            );
            let aspect = if rows == "calls" { "callees" } else { rows };
            let explored = explore.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":key,"aspects":[aspect],
                "detail":if compact {"compact"} else {"full"}}));
            let explored = crate::explore_catalog::rows(
                crate::explore_catalog::section(&explored, aspect),
                "producerCalls",
            );
            let calls = producer_calls(&listed["data"][rows]);
            for calls in [calls.into_iter().cloned().collect(), explored] {
                assert_eq!(calls.len(), 1, "{tool}: {listed}");
                assert_eq!(calls[0]["inClosure"], true, "{tool}: {calls:?}");
                if rows == "callers" {
                    assert_eq!(calls[0]["callerLookupKey"], "src/lib.rs::caller");
                }
            }
        }
    }
}

/// The first `gapCandidates` in an answer.
fn gap_candidates(answer: &Value) -> Vec<Value> {
    match answer {
        Value::Object(fields) => match fields.get("gapCandidates") {
            Some(rows) => rows.as_array().unwrap().clone(),
            None => fields
                .values()
                .map(gap_candidates)
                .find(|rows| !rows.is_empty())
                .unwrap_or_default(),
        },
        Value::Array(rows) => rows
            .iter()
            .map(gap_candidates)
            .find(|rows| !rows.is_empty())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}
