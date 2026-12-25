#![cfg(feature = "test-support")]
//! #1700: the callers and callees sections page with `offset`. Every row comes once, in one
//! order at every `limit`, and the last page counts the whole relation at a pinned basis. The
//! fixture is #1672's: `call_disposition` has 60 bound callers, `classify_all` 50 callees.
use crate::explore_catalog::{Session, completeness, expanded_rows, section, success};
use crate::explore_row_bytes::checkout;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trellis::mcp::catalog::ToolSet;

const CALLEE: &str = "src/call_selection.rs::call_disposition";
const CALLER: &str = "src/call_selection.rs::classify_all";
const CALLERS: usize = 60;
const CALLEES: usize = 50;

/// Every page of one section, following `nextOffset` at the first page's basis.
fn pages(
    session: &mut Session,
    target: &str,
    aspect: &str,
    detail: &str,
    limit: u64,
) -> Vec<Value> {
    let mut pages = Vec::new();
    let mut arguments = json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":[aspect],"detail":detail,"limit":limit,"offset":0});
    loop {
        let answer = session.explore(arguments.clone());
        success(&answer);
        let page = section(&answer, aspect).clone();
        let next = crate::list_status::section_cursor(&page)["nextOffset"].clone();
        assert_eq!(page["page"]["offset"], arguments["offset"], "{page}");
        assert_eq!(answer["truncated"], !next.is_null(), "{answer}");
        arguments["offset"] = next.clone();
        arguments["expectedBasis"] = answer["basis"].clone();
        pages.push(page);
        if next.is_null() {
            return pages;
        }
        assert!(pages.len() <= CALLERS, "paging does not end");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_paging_reaches_every_call_once_in_one_order() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Default);
    for (target, aspect, count) in [(CALLEE, "callers", CALLERS), (CALLER, "callees", CALLEES)] {
        for detail in ["compact", "full"] {
            let mut orders = Vec::new();
            for limit in [50, 7] {
                let all = pages(&mut session, target, aspect, detail, limit);
                // A full page may be cut by the response bytes first; compact fits `limit`.
                if detail == "compact" {
                    assert_eq!(
                        all.len(),
                        count.div_ceil(limit as usize),
                        "{aspect} {limit}"
                    );
                }
                let order: Vec<String> = all
                    .iter()
                    .flat_map(expanded_rows)
                    .map(|row| match row["row"].get("callId") {
                        Some(id) => id.to_string(),
                        None => format!(
                            "{} {} {}",
                            row["row"]["callerLookupKey"], row["row"]["path"], row["row"]["line"]
                        ),
                    })
                    .collect();
                assert_eq!(order.len(), count, "{aspect} {detail} {limit}");
                assert_eq!(
                    order.iter().collect::<BTreeSet<_>>().len(),
                    count,
                    "no call twice"
                );
                // The continuation carried the basis: the last page counts every call.
                let last = completeness(all.last().unwrap());
                assert_eq!(last["status"], "complete", "{last}");
                assert_eq!(last["boundSites"], count, "{last}");
                orders.push(order);
            }
            assert_eq!(orders[0], orders[1], "{aspect} {detail}");
        }
        // The offset just past the last call is an empty last page; beyond it is an error.
        let mut at = |offset: Value| {
            session.explore(json!({"schemaVersion":1,"kind":"symbol","target":target,
                "aspects":[aspect],"offset":offset}))
        };
        let empty = at(json!(count));
        success(&empty);
        assert_eq!(section(&empty, aspect)["rows"], json!([]), "{empty}");
        assert!(section(&empty, aspect)["page"]["nextOffset"].is_null());
        assert_eq!(at(json!(count + 1))["error"]["code"], "range_too_large");
        assert_eq!(at(json!(-1))["error"]["code"], "invalid_request");
    }
}
