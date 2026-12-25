#![cfg(feature = "test-support")]
//! #1690 slice 4: a call rust-analyzer resolved inside a macro is listed with the native calls
//! as producer evidence, with its place and caller, and never as a native call.
use crate::explore_catalog::{
    Checkout, Session, completeness, expanded_rows, rows, section, success, typed_rows,
};
use crate::graph_query_store::{MacroLine, ReferenceCheckout};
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
        ..
    } = checkout;
    Published {
        checkout: Checkout::published(temp, identity, topology).await,
        caller,
        target,
    }
}

const TARGET: &str = "src/endpoint.rs::target";
const CALLER: &str = "src/lib.rs::caller";

fn explored(session: &mut Session, target: &str, aspect: &str, detail: &str) -> Value {
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":[aspect],"detail":detail,"limit":50}));
    success(&answer);
    section(&answer, aspect).clone()
}

/// Each call is listed once, after the native call and before the other uses, with what an
/// agent needs to open it and to ask about its caller.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn producer_calls_follow_the_native_calls_with_their_place_and_caller() {
    let world = published(CALLS).await;
    let mut session = world.checkout.session(ToolSet::Default);
    for (aspect, target) in [("callers", TARGET), ("callees", CALLER)] {
        let compact = expanded_rows(&explored(&mut session, target, aspect, "compact"));
        let types: Vec<_> = compact.iter().map(|row| text(&row["type"])).collect();
        assert!(
            ["incoming_call", "outgoing_call"].contains(&types[0]),
            "{types:?}"
        );
        assert_eq!(types[1..4], ["producerCalls"; 3], "{types:?}");
        assert_eq!(types[4..], ["references"; 2], "{types:?}");
        for (index, row) in compact[1..4].iter().enumerate() {
            let row = &row["row"];
            assert_eq!(row["line"], 4 + index, "{row}");
            assert_eq!(row["calleeText"], "target", "{row}");
            assert_eq!(row["evidenceTier"], "producer", "{row}");
            assert_eq!(row["use"], "call", "{row}");
            assert_eq!(row["origin"], "trellisRun", "{row}");
            assert_eq!(row["inMacro"], true, "{row}");
            if aspect == "callers" {
                assert_eq!(row["callerLookupKey"], CALLER, "{row}");
                assert_eq!(row["callerRole"], "production", "{row}");
            } else {
                assert_eq!(row["target"]["syntaxId"], world.target, "{row}");
                assert_eq!(row["target"]["path"], "src/endpoint.rs", "{row}");
            }
        }
        for row in &compact[4..] {
            assert_eq!(row["row"]["use"], "reference", "{row}");
        }

        let full = explored(&mut session, target, aspect, "full");
        let calls = rows(&full, "producerCalls");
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
        let references = rows(&full, "references");
        let used: BTreeSet<_> = calls
            .iter()
            .chain(&references)
            .map(|row| text(&row["provenanceId"]))
            .collect();
        let proofs: BTreeSet<_> = full["meta"]["referenceProvenance"]
            .as_array()
            .unwrap()
            .iter()
            .map(|proof| text(&proof["id"]))
            .collect();
        assert_eq!(used, proofs, "each row's proof is in the section");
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
    let mut answers = Vec::new();
    for calls in [0, CALLS] {
        let world = published(calls).await;
        let mut session = world.checkout.session(ToolSet::Default);
        let native = |section: Value, direction: &str| section["meta"]["native"][direction].clone();
        let incoming = explored(&mut session, TARGET, "callers", "full");
        let outgoing = explored(&mut session, CALLER, "callees", "full");
        let workspace = session.explore(json!({"schemaVersion":1,"target":".",
            "kind":"workspace","aspects":["declaration"],"detail":"full"}));
        let languages = rows(section(&workspace, "declaration"), "language");
        let sites = languages[1]["semantic"]["sites"].clone();
        assert_eq!(sites["producerCalls"], calls, "{sites}");
        answers.push((
            native(incoming, "incoming"),
            native(outgoing, "outgoing"),
            sites,
        ));
    }
    let candidates = |native: &Value| native["completeness"]["gapCandidates"].clone();
    let (before, after) = (candidates(&answers[0].0), candidates(&answers[1].0));
    let marked = json!({"path":"src/lib.rs","line":4,"cause":"name","region":"macro",
        "unverified":true,"producerCall":true});
    assert_eq!(after, json!([marked]));
    let mut unmarked = marked;
    unmarked.as_object_mut().unwrap().remove("producerCall");
    assert_eq!(before, json!([unmarked]));
    let (without, with) = answers.split_at_mut(1);
    let (without, with) = (&without[0], &mut with[0]);
    with.0["completeness"]["gapCandidates"] = before;
    // The note alone adds that the producer calls are there, outside every count.
    for (old, new) in [(&without.0, &mut with.0), (&without.1, &mut with.1)] {
        let note = |native: &Value| text(&native["completeness"]["note"]).to_owned();
        let old = note(old);
        assert_eq!(note(new), format!("{}{LISTED}", old.trim_end_matches('.')));
        new["completeness"]["note"] = json!(old);
    }
    assert_eq!(without.0["completeness"], with.0["completeness"]);
    assert_eq!(without.0["bindingMatches"], with.0["bindingMatches"]);
    assert_eq!(without.1["completeness"], with.1["completeness"]);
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
    for (relation, target) in [("callers", TARGET), ("callees", CALLER)] {
        for detail in ["compact", "full"] {
            let section = explored(&mut session, target, relation, detail);
            let rows = typed_rows(&section);
            assert_eq!(rows[0]["type"], "producerCalls", "no native row: {section}");
            let listed: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "producerCalls")
                .map(|row| &row["row"])
                .collect();
            assert_eq!(listed.len(), usize::from(CALLS), "{section}");
            assert_marked(&listed, completeness(&section));
            check(completeness(&section), relation, detail == "compact");
        }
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
    for (relation, target) in [("callers", TARGET), ("callees", CALLER)] {
        for detail in ["compact", "full"] {
            // One native call, then the producer calls, then the references.
            for (offset, calls) in [(0, 2), (1, 2), (3, 1), (4, 0)] {
                let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                    "target":target,"aspects":[relation],"offset":offset,"limit":2,
                    "detail":detail}));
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
    let mut session: Session = world.checkout.session(ToolSet::Default);
    for (aspect, target) in [("callers", TARGET), ("callees", CALLER)] {
        for detail in ["compact", "full"] {
            let mut listed = None;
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
                // The same calls, whatever the page size.
                assert_eq!(
                    listed.get_or_insert(calls.clone()),
                    &calls,
                    "{aspect} {detail}"
                );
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
    let mut session = world.checkout.session(ToolSet::Default);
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

/// #1690 slice 5: a call that a macro's body makes is listed at the macro, which says where the
/// callee is written. The use the source does name keeps its own row, and no candidate is
/// marked, since no name in the source is this callee.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_generated_call_is_listed_at_its_macro_without_a_callee_text() {
    let world = published_from(ReferenceCheckout::publish_generated(USES, CALLS)).await;
    let mut session = world.checkout.session(ToolSet::Default);
    for (aspect, target) in [("callers", TARGET), ("callees", CALLER)] {
        let compact = explored(&mut session, target, aspect, "compact");
        let calls = rows(&compact, "producerCalls");
        assert_eq!(calls.len(), usize::from(CALLS), "{compact}");
        for (index, row) in calls.iter().enumerate() {
            assert_eq!(row["line"], 4 + index, "{row}");
            assert_eq!(row["calleeText"], Value::Null, "{row}");
            assert_eq!(row["expansion"]["origin"], "definitionBody", "{row}");
        }
        assert_eq!(rows(&compact, "references").len(), usize::from(USES));
        if aspect == "callers" {
            assert_eq!(calls[0]["callerLookupKey"], CALLER);
            let candidates = &completeness(&compact)["gapCandidates"];
            assert!(candidates[0].get("producerCall").is_none(), "{candidates}");
        }

        let full = explored(&mut session, target, aspect, "full");
        let calls = rows(&full, "producerCalls");
        for row in &calls {
            assert_eq!(row["calleeText"], Value::Null, "{row}");
            let (range, trigger) = (&row["range"], &row["expansion"]["trigger"]["range"]);
            assert!(
                range["start"].as_u64() <= trigger["start"].as_u64()
                    && trigger["end"].as_u64() <= range["end"].as_u64(),
                "{row}"
            );
        }
        for proof in full["meta"]["referenceProvenance"].as_array().unwrap() {
            if calls.iter().any(|row| row["provenanceId"] == proof["id"]) {
                assert!(proof.to_string().contains("generatedUse"), "{proof}");
            }
        }
    }
}

/// The mark compares places, not text: a candidate is the producer's callee exactly when it is
/// the same written token, however the callee is spelled and whatever else is on its line. In
/// both details.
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
        for detail in ["compact", "full"] {
            let target = format!("src/endpoint.rs::{name}");
            let answer = explored(&mut session, &target, "callers", detail);
            let candidates = gap_candidates(&answer);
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
        let section = explored(&mut session, TARGET, "callers", "full");
        assert_eq!(rows(&section, "producerCalls").len(), 1, "{section}");
        assert_eq!(rows(&section, "incoming_call").len(), 1, "{section}");
        assert_eq!(completeness(&section)["status"], "partial", "{section}");
        let candidates = gap_candidates(&section);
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
    for detail in ["compact", "full"] {
        for (aspect, target) in [("callers", TARGET), ("callees", CALLER)] {
            let section = explored(&mut session, target, aspect, detail);
            let calls = rows(&section, "producerCalls");
            assert_eq!(calls.len(), 1, "{section}");
            assert_eq!(calls[0]["inClosure"], true, "{calls:?}");
            if aspect == "callers" {
                assert_eq!(calls[0]["callerLookupKey"], CALLER, "{calls:?}");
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
