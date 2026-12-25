#![cfg(feature = "test-support")]
//! #1700: `trellis_incoming_calls` and `trellis_outgoing_calls` page with `offset`, say how to
//! continue at the maximum `limit`, and return Explore's slim compact rows (#1672). The
//! fixture is #1672's: `call_disposition` has 60 bound callers, `classify_all` 50 callees.
use crate::explore_catalog::Session;
use crate::explore_row_bytes::checkout;
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trellis::mcp::catalog::ToolSet;

const CALLEE: &str = "src/call_selection.rs::call_disposition";
const CALLER: &str = "src/call_selection.rs::classify_all";
const CALLERS: usize = 60;
const CALLEES: usize = 50;

fn ask(session: &mut Session, tool: &str, arguments: Value) -> Value {
    let answer = session.ask(tool, arguments);
    assert!(answer.get("error").is_none(), "{answer}");
    validate_structured_content(&[json!({"name":tool,"structuredContent":answer})]);
    // #1790: every page's first native call carries its answer's status.
    crate::list_status::assert_call_list_marked(&answer);
    answer
}

fn bytes(value: &Value) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

/// Every page of one request, following `page.nextCall` from `first`; each page's
/// `completeness.truncated` agrees with its `nextOffset`, and the continuation is the request
/// with the next offset and the answer's basis.
fn pages(session: &mut Session, tool: &str, first: Value) -> Vec<Value> {
    let mut pages = Vec::new();
    let mut arguments = first;
    loop {
        let answer = ask(session, tool, arguments.clone());
        let data = &answer["data"];
        let next = &data["page"]["nextOffset"];
        assert_eq!(data["page"]["offset"], arguments["offset"], "{data}");
        assert_eq!(data["completeness"]["truncated"], !next.is_null(), "{data}");
        let call = data["page"].get("nextCall").cloned();
        pages.push(answer.clone());
        let Some(call) = call else {
            assert!(next.is_null(), "{data}");
            return pages;
        };
        assert_eq!(call["tool"], tool);
        let mut expected = arguments.clone();
        expected["offset"] = next.clone();
        expected["expectedBasis"] = answer["evidenceBasis"].clone();
        assert_eq!(call["arguments"], expected, "{call}");
        arguments = call["arguments"].clone();
        assert!(pages.len() <= CALLERS, "paging does not end");
    }
}

/// A caller's identity on a full row (its call ID) or a compact one (its path, line and key).
fn caller_key(row: &Value) -> String {
    match row.get("callId") {
        Some(id) => id.as_str().unwrap().to_owned(),
        None => format!("{}:{}:{}", row["path"], row["line"], row["callerLookupKey"]),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_incoming_pages_reach_every_caller_once_in_order() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
    for compact in [false, true] {
        let mut orders = Vec::new();
        for limit in [50, 7] {
            let all = pages(
                &mut session,
                "trellis_incoming_calls",
                json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":limit,
                    "offset":0,"compact":compact}),
            );
            // A full page may be cut by the response bytes first; compact fits `limit`.
            if compact {
                assert_eq!(all.len(), CALLERS.div_ceil(limit), "limit {limit}");
            }
            let order: Vec<String> = all
                .iter()
                .flat_map(|page| page["data"]["callers"].as_array().unwrap().clone())
                .map(|row| caller_key(&row))
                .collect();
            assert_eq!(order.len(), CALLERS, "limit {limit}");
            assert_eq!(
                order.iter().collect::<BTreeSet<_>>().len(),
                CALLERS,
                "no caller twice"
            );
            orders.push(order);
        }
        // Pages of 7 list the callers in the same order as pages of 50.
        assert_eq!(orders[0], orders[1], "compact {compact}");
    }
    // The same pages, asked again, answer the same.
    let page = json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":7,"offset":21});
    let first = ask(&mut session, "trellis_incoming_calls", page.clone());
    let again = ask(&mut session, "trellis_incoming_calls", page);
    assert_eq!(first["data"], again["data"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_note_points_to_offset_at_the_maximum_limit() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
    let note = |answer: &Value| {
        answer["data"]["completeness"]["note"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let at_max = ask(
        &mut session,
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50,"compact":true}),
    );
    assert_eq!(at_max["data"]["page"]["nextOffset"], 50);
    assert!(
        note(&at_max).starts_with("More sites: page with offset 50"),
        "{}",
        note(&at_max)
    );
    assert!(
        !note(&at_max).contains("raise `limit`"),
        "{}",
        note(&at_max)
    );
    // Full rows fill the response before fifty: the byte cut continues where it stopped.
    let cut = ask(
        &mut session,
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50}),
    );
    let next = cut["data"]["page"]["nextOffset"].as_u64().unwrap();
    assert_eq!(
        cut["truncationReason"], "response_bytes",
        "{}",
        cut["data"]["page"]
    );
    assert_eq!(
        cut["data"]["callers"].as_array().unwrap().len() as u64,
        next
    );
    assert!(
        note(&cut).starts_with(&format!("More sites: page with offset {next}")),
        "{}",
        note(&cut)
    );
    let below = ask(
        &mut session,
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":7}),
    );
    assert!(
        note(&below).starts_with("More sites past the limit: raise `limit` or page with offset 7"),
        "{}",
        note(&below)
    );
    let outgoing = ask(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"lookupKey":CALLER,"limit":20}),
    );
    assert!(
        note(&outgoing).contains("raise `limit` or page with offset 20"),
        "{}",
        note(&outgoing)
    );
}

/// The last page reports the whole relation only when every page was read at one basis.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_last_page_is_complete_only_at_a_pinned_basis() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
    let all = pages(
        &mut session,
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50,"offset":0,"compact":true}),
    );
    assert_eq!(all.len(), 2);
    let first = &all[0]["data"]["completeness"];
    assert_eq!(first["status"], "partial", "{first}");
    assert_eq!(first["boundSites"], 50, "{first}");
    // The continuation carried the basis: the last page counts all sixty callers.
    let last = &all[1]["data"]["completeness"];
    assert_eq!(
        (&last["status"], &last["truncated"]),
        (&json!("complete"), &json!(false)),
        "{last}"
    );
    assert_eq!(
        (&last["boundSites"], &last["unprovenSites"]),
        (&json!(CALLERS), &json!(0)),
        "{last}"
    );
    assert_eq!(all[1]["partial"], false, "{}", all[1]);
    // Without a basis the same page is only itself.
    let unpinned = ask(
        &mut session,
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50,"offset":50,"compact":true}),
    );
    let completeness = &unpinned["data"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{completeness}");
    assert_eq!(completeness["truncated"], false, "{completeness}");
    assert_eq!(completeness["boundSites"], CALLERS - 50, "{completeness}");
    assert!(
        completeness["note"].as_str().unwrap().starts_with(
            "The sites before offset 50 are on earlier pages; pass expectedBasis to prove \
             the whole set"
        ),
        "{completeness}"
    );
    // The outgoing calls' last page does the same.
    let all = pages(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"lookupKey":CALLER,"limit":20,"offset":0}),
    );
    assert_eq!(all.len(), 3);
    let last = &all[2]["data"]["completeness"];
    assert_eq!(last["status"], "complete", "{last}");
    assert_eq!(last["boundSites"], CALLEES, "{last}");
    let unpinned = ask(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"lookupKey":CALLER,"limit":20,"offset":40}),
    );
    assert_eq!(unpinned["data"]["completeness"]["status"], "partial");
    assert_eq!(unpinned["data"]["completeness"]["boundSites"], 10);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_outgoing_pages_and_offsets_past_the_end() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
    for compact in [false, true] {
        let all = pages(
            &mut session,
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"lookupKey":CALLER,"limit":20,"offset":0,
                "compact":compact}),
        );
        let lines: Vec<u64> = all
            .iter()
            .flat_map(|page| page["data"]["calls"].as_array().unwrap().clone())
            .map(|call| {
                call.get("line")
                    .cloned()
                    .unwrap_or_else(|| call["lines"]["start"].clone())
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(lines.len(), CALLEES, "compact {compact}");
        assert!(lines.windows(2).all(|pair| pair[0] < pair[1]), "{lines:?}");
    }
    for (tool, key, end) in [
        ("trellis_incoming_calls", CALLEE, CALLERS),
        ("trellis_outgoing_calls", CALLER, CALLEES),
    ] {
        // The offset just past the last call is an empty last page; beyond it is an error.
        let empty = ask(
            &mut session,
            tool,
            json!({"schemaVersion":1,"lookupKey":key,"offset":end}),
        );
        let items = if tool == "trellis_incoming_calls" {
            "callers"
        } else {
            "calls"
        };
        assert_eq!(empty["data"][items], json!([]), "{empty}");
        assert!(empty["data"]["page"]["nextOffset"].is_null(), "{empty}");
        let past = session.ask(
            tool,
            json!({"schemaVersion":1,"lookupKey":key,"offset":end + 1}),
        );
        assert_eq!(past["error"]["code"], "range_too_large", "{past}");
        let bad = session.ask(tool, json!({"schemaVersion":1,"lookupKey":key,"offset":-1}));
        assert_eq!(bad["error"]["code"], "invalid_request", "{bad}");
    }
}

/// Compact rows are Explore's slim call rows, about 200 bytes (an outgoing row also names its
/// target); full rows are unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_compact_rows_are_slim_and_full_rows_unchanged() {
    let checkout = checkout().await;
    let mut session = checkout.paused_session(ToolSet::Classic).await;
    let args = json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":50,"compact":true});
    let compact = ask(&mut session, "trellis_incoming_calls", args.clone());
    let rows = compact["data"]["callers"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    let per_row = rows.iter().map(bytes).sum::<usize>() / rows.len();
    println!(
        "incoming compact: {} rows, {per_row} B per row, response {} B",
        rows.len(),
        bytes(&compact)
    );
    assert!(
        per_row <= 200,
        "{per_row} B per compact caller row: {}",
        rows[0]
    );
    let defaults = &compact["data"]["defaults"];
    assert_eq!(defaults["freshness"], "fresh", "{defaults}");
    assert_eq!(defaults["evidenceTier"], "semantic", "{defaults}");
    assert!(compact["data"].get("documents").is_none());
    for row in rows {
        assert!(row["path"].as_str().unwrap().starts_with("src/graph_read/"));
        assert_eq!(row["line"], 4, "{row}");
        assert!(
            row["callerLookupKey"]
                .as_str()
                .unwrap()
                .contains("::resolve_callback_variant_"),
            "{row}"
        );
        assert_eq!(row["bindingMatch"], "boundHere");
        for field in [
            "callId",
            "ownerSyntaxId",
            "callerDisplayKey",
            "doc",
            "lines",
            "range",
            "calleeRange",
            "targetId",
            "target",
            "freshness",
            "matchedBy",
            "staleBecause",
            "projection",
        ] {
            assert!(row.get(field).is_none(), "{field}: {row}");
        }
    }
    // The same rows as an Explore callers section's.
    let explore = checkout
        .paused_session(ToolSet::Default)
        .await
        .explore(json!({"schemaVersion":1,"kind":"symbol","target":CALLEE,
            "aspects":["callers"],"limit":50}));
    let section = explore["data"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["aspect"] == "callers")
        .unwrap();
    let explored = crate::explore_catalog::expanded_rows(section);
    assert_eq!(explored.len(), rows.len());
    for (explored, row) in explored.iter().zip(rows) {
        for (field, value) in explored["row"].as_object().unwrap() {
            let listed = row.get(field).unwrap_or(&defaults[field]);
            assert_eq!(value, listed, "{field}: {explored}");
        }
    }

    let outgoing = ask(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"lookupKey":CALLER,"limit":50,"compact":true}),
    );
    let calls = outgoing["data"]["calls"].as_array().unwrap();
    let per_call = calls.iter().map(bytes).sum::<usize>() / calls.len();
    println!(
        "outgoing compact: {} calls, {per_call} B per call",
        calls.len()
    );
    // An outgoing row also names its located target, path and syntax ID.
    assert!(
        per_call <= 256,
        "{per_call} B per compact call row: {}",
        calls[0]
    );
    assert_eq!(
        outgoing["data"]["defaults"]["path"],
        "src/call_selection.rs"
    );

    // Full detail is the inherited DTO, with the page added.
    let full = ask(
        &mut session,
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":CALLEE,"limit":10}),
    );
    let data = &full["data"];
    assert!(data.get("defaults").is_none() && data["documents"].is_array());
    for row in data["callers"].as_array().unwrap() {
        for field in [
            "callId",
            "ownerSyntaxId",
            "callerDisplayKey",
            "doc",
            "lines",
            "range",
            "calleeRange",
            "binding",
            "semanticBasisRef",
            "matchedBy",
            "freshness",
            "evidenceTier",
        ] {
            assert!(row.get(field).is_some(), "{field}: {row}");
        }
    }
}

/// A checkout whose `src/lib.rs` declares `sink` and a function named `name` that calls it
/// twice.
async fn long_key_checkout(name: &str) -> crate::explore_catalog::Checkout {
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let lib = format!("pub fn sink() {{}}\npub fn {name}() {{\n    sink();\n    sink();\n}}\n");
    let spec = crate::graph_fixtures::Spec::new(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", &lib),
    ]);
    let mut publisher = crate::graph_fixtures::Publisher::open(temp.path(), &root);
    publisher
        .store
        .mcp_prepare_virgin_queue_for_tests()
        .unwrap();
    publisher.publish(&spec);
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    crate::explore_catalog::Checkout::published(temp, identity, topology).await
}

/// #1700 review: a ready-to-send `nextCall` is always sendable. A request that fits the
/// 16,384-byte request cap with a long `lookupKey` gets a continuation whose added `offset`
/// and `expectedBasis` would not fit, so the answer leaves `nextCall` out and keeps
/// `nextOffset`; the same request by `symbolId` continues it. A short key's `nextCall` goes
/// through the transport as given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_next_call_is_left_out_when_it_would_not_fit_a_request() {
    use trellis::mcp::wire::REQUEST_BYTES;
    let frame = |arguments: &Value| {
        bytes(&crate::mcp_protocol::modern(
            json!(9),
            "tools/call",
            json!({"name":"trellis_outgoing_calls","arguments":arguments}),
        ))
    };
    // A name that puts the first request about 40 bytes under the cap.
    let args = |name: &str| {
        json!({"schemaVersion":1,"lookupKey":format!("src/lib.rs::{name}"),"limit":1,
            "compact":true})
    };
    let base = frame(&args(""));
    let name = format!("f{}", "a".repeat(REQUEST_BYTES - 40 - base - 1));
    let checkout = long_key_checkout(&name).await;
    let mut session = checkout.session(ToolSet::Classic);
    let first = args(&name);
    assert!(frame(&first) <= REQUEST_BYTES);
    let answer = ask(&mut session, "trellis_outgoing_calls", first.clone());
    let page = &answer["data"]["page"];
    assert_eq!(page["nextOffset"], 1, "{page}");
    assert!(page.get("nextCall").is_none(), "{page}");
    assert_eq!(answer["data"]["completeness"]["truncated"], true);
    // The literal continuation would be over the cap: the transport refuses it.
    let mut literal = first.clone();
    literal["offset"] = json!(1);
    literal["expectedBasis"] = answer["evidenceBasis"].clone();
    assert!(frame(&literal) > REQUEST_BYTES, "{} bytes", frame(&literal));
    let refused = session.request(
        "tools/call",
        json!({"name":"trellis_outgoing_calls","arguments":literal}),
    );
    assert_eq!(refused["error"]["code"], -32600, "{refused}");
    // The same request by `symbolId` continues it, at the same basis, to the last page.
    let mut session = checkout.session(ToolSet::Classic);
    let last = ask(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"symbolId":answer["data"]["symbolId"],"limit":1,
            "compact":true,"offset":1,"expectedBasis":answer["evidenceBasis"]}),
    );
    assert_eq!(last["data"]["calls"].as_array().unwrap().len(), 1, "{last}");
    assert!(last["data"]["page"]["nextOffset"].is_null(), "{last}");
    // A short key's hint is present and goes through the transport as given.
    let checkout = long_key_checkout("short_caller").await;
    let mut session = checkout.session(ToolSet::Classic);
    let answer = ask(&mut session, "trellis_outgoing_calls", args("short_caller"));
    let call = &answer["data"]["page"]["nextCall"];
    assert!(frame(&call["arguments"]) <= REQUEST_BYTES);
    let reply = session.request(
        "tools/call",
        json!({"name":call["tool"],"arguments":call["arguments"]}),
    );
    assert!(reply.get("error").is_none(), "{reply}");
    let next = &reply["result"]["structuredContent"]["data"];
    assert_eq!(next["calls"].as_array().unwrap().len(), 1, "{next}");
    assert!(next["page"]["nextOffset"].is_null(), "{next}");
}
