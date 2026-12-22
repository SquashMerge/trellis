#![cfg(feature = "test-support")]
//! #1690 slice 1: `trellis_incoming_calls` and `trellis_outgoing_calls` page one ordered
//! stream, the native calls and then the producer references, and a call graph hands each
//! retained subject's producer rows off to them at its pinned basis.
use crate::explore_catalog::{Checkout, Session};
use crate::graph_query_store::{ReferenceCheckout, ReferenceFanout};
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use trellis::mcp::catalog::ToolSet;

/// Producer references to `target` inside `caller`, after its one native call.
const REFERENCES: u16 = 24;

pub(super) fn ask(session: &mut Session, tool: &str, arguments: Value) -> Value {
    let answer = session.ask(tool, arguments);
    validate_structured_content(&[json!({"name":tool,"structuredContent":answer})]);
    answer
}

fn native_rows(tool: &str) -> &'static str {
    if tool == "trellis_incoming_calls" {
        "callers"
    } else {
        "calls"
    }
}

/// A reference row's identity: its document, span and target.
fn reference_key(row: &Value) -> String {
    format!(
        "{}:{}-{}>{}",
        row["document"]["path"].as_str().unwrap(),
        row["range"]["start"],
        row["range"]["end"],
        row["targetSyntaxId"].as_str().unwrap()
    )
}

/// One page's rows in stream order: its native rows, then its producer rows: the calls of its
/// call list and then its references.
struct Page {
    answer: Value,
    native: usize,
    references: Vec<Value>,
}

/// Every page of one request, following `page.nextCall` (pinned to the first answer's
/// basis). Each page agrees with its own cursor and carries the segment's whole total.
fn pages(session: &mut Session, tool: &str, first: Value) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut arguments = first;
    loop {
        let answer = ask(session, tool, arguments.clone());
        assert!(answer.get("error").is_none(), "{answer}");
        // #1790: only the first native call is marked; producer references never are, and a
        // `segment:"producer"` page lists no native call to mark.
        crate::list_status::assert_call_list_marked(&answer);
        let data = &answer["data"];
        let next = data["page"]["nextOffset"].clone();
        assert_eq!(data["page"]["offset"], arguments["offset"], "{data}");
        assert_eq!(data["completeness"]["truncated"], !next.is_null(), "{data}");
        assert_eq!(answer["truncated"], !next.is_null(), "{answer}");
        let references = data["references"]["items"].as_array().unwrap().clone();
        let (native, calls): (Vec<Value>, Vec<Value>) = data[native_rows(tool)]
            .as_array()
            .unwrap()
            .iter()
            .cloned()
            .partition(|row| row["evidenceTier"] != "producer");
        assert_eq!(
            data["producerCalls"]["omitted"],
            data["producerCalls"]["total"].as_u64().unwrap() as usize - calls.len(),
            "{data}"
        );
        let total = data["references"]["total"].as_u64().unwrap() as usize;
        assert_eq!(
            data["references"]["omitted"],
            total - references.len(),
            "{data}"
        );
        // Each emitted row's proof is in the page's own closure.
        let proofs: BTreeSet<_> = data["references"]["provenance"]
            .as_array()
            .unwrap()
            .iter()
            .map(|proof| proof["id"].as_str().unwrap())
            .collect();
        let used: BTreeSet<_> = references
            .iter()
            .map(|row| row["provenanceId"].as_str().unwrap())
            .collect();
        assert_eq!(used, proofs, "{data}");
        let native = native.len();
        let references: Vec<Value> = calls.into_iter().chain(references).collect();
        let listed = native + references.len();
        if let Some(limit) = arguments["limit"].as_u64() {
            assert!(listed <= limit as usize, "{data}");
        }
        let call = data["page"].get("nextCall").cloned();
        match next.as_u64() {
            Some(next) => {
                assert_eq!(
                    next,
                    arguments["offset"].as_u64().unwrap() + listed as u64,
                    "{data}"
                );
                let call = call.expect("a continuation");
                let mut expected = arguments.clone();
                expected["offset"] = json!(next);
                expected["expectedBasis"] = answer["evidenceBasis"].clone();
                assert_eq!(call["arguments"], expected, "{call}");
                arguments = call["arguments"].clone();
            }
            None => assert!(call.is_none(), "{data}"),
        }
        pages.push(Page {
            answer,
            native,
            references,
        });
        if next.is_null() {
            return pages;
        }
        assert!(pages.len() <= 4 * usize::from(REFERENCES), "paging ends");
    }
}

/// #1690 (D1, D2): at a pinned basis, pages of the stream neither repeat nor skip a row,
/// whatever the limit or detail: the native call comes first, then every reference once, in
/// source order, and each page reports the reference segment's whole total.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_paging_pinned_pages_list_calls_then_every_reference_once() {
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        caller,
        target,
        ..
    } = ReferenceCheckout::publish_repeated(true, REFERENCES);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session(ToolSet::Default);
    for (tool, root) in [
        ("trellis_incoming_calls", &target),
        ("trellis_outgoing_calls", &caller),
    ] {
        let mut orders = Vec::new();
        for compact in [false, true] {
            for limit in [1_u64, 2, 7, 50] {
                let all = pages(
                    &mut session,
                    tool,
                    json!({"schemaVersion":1,"symbolId":root,"limit":limit,"offset":0,
                        "compact":compact}),
                );
                let native: usize = all.iter().map(|page| page.native).sum();
                assert_eq!(native, 1, "{tool} limit {limit}");
                // The native call is on the first page, before any reference.
                assert_eq!(all[0].native, 1);
                let rows: Vec<Value> = all
                    .iter()
                    .flat_map(|page| page.references.clone())
                    .collect();
                assert_eq!(rows.len(), usize::from(REFERENCES), "{tool} limit {limit}");
                let keys: Vec<String> = rows.iter().map(reference_key).collect();
                assert_eq!(
                    keys.iter().collect::<BTreeSet<_>>().len(),
                    keys.len(),
                    "no reference twice"
                );
                // Source order: one document, ascending spans.
                let starts: Vec<u64> = rows
                    .iter()
                    .map(|row| row["range"]["start"].as_u64().unwrap())
                    .collect();
                assert!(
                    starts.windows(2).all(|pair| pair[0] < pair[1]),
                    "{starts:?}"
                );
                for page in &all {
                    assert_eq!(
                        page.answer["data"]["references"]["total"], REFERENCES,
                        "every page carries the whole segment total"
                    );
                }
                // A page that cut nothing on bytes lists exactly `limit` rows.
                if limit < 7 {
                    for page in &all[..all.len() - 1] {
                        assert_eq!(page.native + page.references.len(), limit as usize);
                    }
                }
                orders.push(keys);
            }
        }
        assert!(orders.windows(2).all(|pair| pair[0] == pair[1]), "{tool}");
        // A page that spans the segments: the native call, then the first references.
        let spanning = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"limit":3}),
        );
        let data = &spanning["data"];
        assert_eq!(data[native_rows(tool)].as_array().unwrap().len(), 1);
        assert_eq!(data["references"]["items"].as_array().unwrap().len(), 2);
        assert_eq!(data["references"]["omitted"], REFERENCES - 2);
        assert_eq!(data["page"]["nextOffset"], 3);
        assert_eq!(spanning["truncationReason"], "limit");
        assert!(
            data["completeness"]["note"]
                .as_str()
                .unwrap()
                .contains("raise `limit` or page with offset 3"),
            "{data}"
        );
        // A page inside the native segment reads no reference row but counts them all.
        let native_only = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"limit":1}),
        );
        assert_eq!(native_only["data"]["references"]["items"], json!([]));
        assert_eq!(native_only["data"]["references"]["total"], REFERENCES);
        assert_eq!(native_only["data"]["references"]["omitted"], REFERENCES);
    }
}

/// #1690 (D2): `segment:"producer"` pages the references alone; the stream's ends, a moved
/// basis and an unpinned page past the native calls are measured against the whole stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_paging_producer_segment_ends_and_basis() {
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        caller,
        target,
        ..
    } = ReferenceCheckout::publish_repeated(true, REFERENCES);
    let checkout = Checkout::published(temp, identity, topology).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let mut session = checkout.session(ToolSet::Default);
    let end = usize::from(REFERENCES);
    for (tool, root) in [
        ("trellis_incoming_calls", &target),
        ("trellis_outgoing_calls", &caller),
    ] {
        let all = pages(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"limit":50,"offset":0}),
        );
        let stream: Vec<String> = all
            .iter()
            .flat_map(|page| page.references.iter().map(reference_key))
            .collect();
        let producer = pages(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"limit":5,"offset":0,
                "segment":"producer"}),
        );
        let only: Vec<String> = producer
            .iter()
            .flat_map(|page| page.references.iter().map(reference_key))
            .collect();
        assert_eq!(
            only, stream,
            "{tool}: the same references in the same order"
        );
        for page in &producer {
            assert_eq!(page.native, 0, "{tool}");
            let completeness = &page.answer["data"]["completeness"];
            assert_eq!(completeness["status"], "partial", "{completeness}");
            assert!(
                completeness["note"]
                    .as_str()
                    .unwrap()
                    .contains("ative calls are not listed with segment \"producer\""),
                "{completeness}"
            );
        }
        for (segment, end) in [("all", end + 1), ("producer", end)] {
            // The offset just past the last row is an empty last page; beyond it, an error.
            let empty = ask(
                &mut session,
                tool,
                json!({"schemaVersion":1,"symbolId":root,"offset":end,"segment":segment}),
            );
            assert_eq!(empty["data"][native_rows(tool)], json!([]), "{empty}");
            assert_eq!(empty["data"]["references"]["items"], json!([]), "{empty}");
            assert_eq!(empty["data"]["references"]["total"], REFERENCES);
            assert!(empty["data"]["page"]["nextOffset"].is_null(), "{empty}");
            let past = ask(
                &mut session,
                tool,
                json!({"schemaVersion":1,"symbolId":root,"offset":end + 1,"segment":segment}),
            );
            assert_eq!(past["error"]["code"], "range_too_large", "{past}");
        }
        // A producer-only page reads no native relation; a page of the whole stream does.
        let reads = || runtime.mcp_native_call_reads_for_tests().unwrap();
        let before = reads();
        for offset in [0, 3, end] {
            ask(
                &mut session,
                tool,
                json!({"schemaVersion":1,"symbolId":root,"offset":offset,"segment":"producer"}),
            );
        }
        assert_eq!(
            reads(),
            before,
            "{tool}: no native read for a producer page"
        );
        ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"segment":"all"}),
        );
        assert_eq!(reads(), before + 1, "{tool}: the native segment is read");
        let bad = session.ask(
            tool,
            json!({"schemaVersion":1,"symbolId":root,"segment":"native"}),
        );
        assert_eq!(bad["error"]["code"], "invalid_request", "{bad}");
        // An unpinned last page past the native call cannot prove the whole set.
        let unpinned = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"symbolId":root,"offset":end - 1,"limit":50}),
        );
        let completeness = &unpinned["data"]["completeness"];
        assert!(
            unpinned["data"]["page"]["nextOffset"].is_null(),
            "{unpinned}"
        );
        assert_eq!(completeness["status"], "partial", "{completeness}");
        assert!(
            completeness["note"]
                .as_str()
                .unwrap()
                .contains("pass expectedBasis to prove the whole set"),
            "{completeness}"
        );
        // Pinned, the same last page recounts the native call before it.
        let mut pinned = json!({"schemaVersion":1,"symbolId":root,"offset":end - 1,"limit":50,
            "expectedBasis":unpinned["evidenceBasis"]});
        let last = ask(&mut session, tool, pinned.clone());
        let recount = &last["data"]["completeness"];
        assert_eq!(
            recount["boundSites"].as_u64().unwrap() + recount["unprovenSites"].as_u64().unwrap(),
            1,
            "{recount}"
        );
        assert!(!recount["note"].as_str().unwrap().contains("earlier pages"));
        // When the basis moves, a pinned page fails and the client restarts at offset 0.
        pinned["expectedBasis"]["indexRevision"] = json!(9007199254740991_u64);
        let moved = session.ask(tool, pinned);
        assert_eq!(moved["error"]["code"], "revision_conflict", "{moved}");
    }
}

/// The reference rows of each subject, read through the standalone tool at `basis` from
/// offset 0 with `segment:"producer"`: the stream a graph's handoff continues.
fn standalone_stream(
    session: &mut Session,
    tool: &str,
    arguments: &Value,
    subject: &str,
) -> Vec<String> {
    drain(session, tool, arguments, subject, 0, 50)
}

/// Every reference of one subject's producer stream from `offset` to its end, following each
/// page's `nextCall` from the handoff's own arguments, `limit` rows a page.
fn drain(
    session: &mut Session,
    tool: &str,
    arguments: &Value,
    subject: &str,
    offset: usize,
    limit: u64,
) -> Vec<String> {
    let mut first = arguments.clone();
    first["symbolId"] = json!(subject);
    first["offset"] = json!(offset);
    first["limit"] = json!(limit);
    let all = pages(session, tool, first);
    assert!(
        all.last().unwrap().answer["data"]["page"]["nextOffset"].is_null(),
        "drained to the end"
    );
    all.iter()
        .flat_map(|page| page.references.iter().map(reference_key))
        .collect()
}

/// Follow one graph answer's producer handoff and check that it skips no row of any
/// retained subject: every row the sample emitted for a subject with an entry at offset `k`
/// is exactly the first `k` rows of its standalone stream, the pages from `k` hold the rest,
/// and every node from `restartFromNode` restarts at 0. Returns the subjects it followed.
pub(super) fn follow_handoff(session: &mut Session, answer: &Value) -> BTreeSet<String> {
    let data = &answer["data"];
    let handoff = &data["producerHandoff"];
    let tool = handoff["tool"].as_str().unwrap();
    let arguments = &handoff["arguments"];
    assert_eq!(arguments["segment"], "producer", "{handoff}");
    assert_eq!(
        arguments["expectedBasis"], answer["evidenceBasis"],
        "{handoff}"
    );
    let broadened = !handoff["broadened"].as_array().unwrap().is_empty();
    let mut sample = BTreeMap::<String, Vec<String>>::new();
    for item in ["producerCalls", "references"]
        .iter()
        .flat_map(|field| data[*field]["items"].as_array().unwrap())
    {
        sample
            .entry(item["subjectSyntaxId"].as_str().unwrap().to_owned())
            .or_default()
            .push(reference_key(item));
    }
    let nodes: Vec<String> = data["result"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["declaration"]["syntaxId"].as_str().unwrap().to_owned())
        .collect();
    let restart = handoff["restartFromNode"]
        .as_u64()
        .map_or(nodes.len(), |index| index as usize);
    let mut followed = BTreeSet::new();
    let mut entries = BTreeMap::new();
    for entry in handoff["subjects"].as_array().unwrap() {
        let subject = entry["symbolId"].as_str().unwrap().to_owned();
        let offset = entry["offset"].as_u64().unwrap() as usize;
        assert!(
            offset < entry["total"].as_u64().unwrap() as usize,
            "{entry}"
        );
        if broadened {
            assert_eq!(offset, 0, "a broadened handoff restarts at 0: {entry}");
        }
        assert!(entries.insert(subject, offset).is_none(), "{handoff}");
    }
    for (subject, offset) in &entries {
        let stream = standalone_stream(session, tool, arguments, subject);
        let emitted = sample.get(subject).cloned().unwrap_or_default();
        if broadened {
            // The standalone stream is a known superset of what the graph read.
            assert!(emitted.iter().all(|row| stream.contains(row)), "{subject}");
        } else {
            assert_eq!(emitted.len(), *offset, "{subject}");
            assert_eq!(&stream[..*offset], &emitted[..], "{subject}: a prefix");
        }
        // Paged to its end from the entry's offset, a few rows a page, the continuation reads
        // exactly the rest of the stream.
        let rest = drain(session, tool, arguments, subject, *offset, 2);
        assert_eq!(&rest[..], &stream[*offset..], "{subject}: the exact rest");
        followed.insert(subject.clone());
    }
    for (subject, emitted) in &sample {
        if entries.contains_key(subject) || nodes[restart.min(nodes.len())..].contains(subject) {
            continue;
        }
        // No entry and before the restart: the sample emitted the subject whole.
        let stream = standalone_stream(session, tool, arguments, subject);
        if broadened {
            assert!(emitted.iter().all(|row| stream.contains(row)), "{subject}");
        } else {
            assert_eq!(&stream, emitted, "{subject}: emitted whole");
        }
        followed.insert(subject.clone());
    }
    for subject in &nodes[restart.min(nodes.len())..] {
        // Every node from the restart index drains from offset 0, an empty last page for a
        // node with no producer rows.
        let stream = drain(session, tool, arguments, subject, 0, 2);
        let emitted = sample.get(subject).cloned().unwrap_or_default();
        assert!(emitted.iter().all(|row| stream.contains(row)), "{subject}");
        followed.insert(subject.clone());
    }
    followed
}

/// #1690 (D4): a graph hands every retained subject's producer rows off to the standalone
/// tool of its direction at its basis; with `app` or without tests, the handoff names the
/// filters it broadens and starts each subject at 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_paging_graph_handoff_reaches_every_retained_subject() {
    let ReferenceFanout {
        temp,
        identity,
        topology,
        entry,
        target,
        ..
    } = ReferenceFanout::publish();
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session(ToolSet::Default);
    for compact in [false, true] {
        for (direction, root, tool) in [
            ("callees", &entry, "trellis_outgoing_calls"),
            ("callers", &target, "trellis_incoming_calls"),
        ] {
            for (app, include_tests, broadened) in [
                (None, true, json!([])),
                (None, false, json!(["includeTests"])),
                (Some("main"), true, json!(["app"])),
            ] {
                let mut args = json!({"schemaVersion":1,"symbolId":root,
                    "direction":direction,"compact":compact,"depth":2,
                    "maxNodes":150,"maxCalls":500,"includeTests":include_tests});
                if let Some(app) = app {
                    args["app"] = json!(app);
                }
                let answer = ask(&mut session, "trellis_call_graph", args);
                assert!(answer.get("error").is_none(), "{answer}");
                let handoff = &answer["data"]["producerHandoff"];
                assert_eq!(handoff["tool"], tool, "{handoff}");
                assert_eq!(handoff["broadened"], broadened, "{handoff}");
                let followed = follow_handoff(&mut session, &answer);
                assert!(!followed.is_empty(), "{direction} {app:?} {include_tests}");
            }
        }
    }
}
