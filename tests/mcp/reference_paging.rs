#![cfg(feature = "test-support")]
//! #1690 slice 1: an Explore callers or callees section pages one ordered stream, its native
//! calls and then its producer references.
use crate::explore_catalog::{Checkout, Session, completeness, section, success, typed_rows};
use crate::graph_query_store::ReferenceCheckout;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trellis::mcp::catalog::ToolSet;

/// More references than a page of any limit under test holds.
const REFERENCES: u16 = 12;

/// Every page of `aspect`'s rows, tagged, read at the first page's basis. Each page agrees
/// with its own cursor and carries the whole stream's total.
fn pages(
    session: &mut Session,
    target: &str,
    aspect: &str,
    detail: &str,
    limit: usize,
) -> Vec<Vec<Value>> {
    let mut arguments = json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":[aspect],"detail":detail,"limit":limit,"offset":0});
    let mut pages = Vec::new();
    loop {
        let answer = session.explore(arguments.clone());
        success(&answer);
        let section = section(&answer, aspect);
        let page = &section["page"];
        assert_eq!(page["offset"], arguments["offset"], "{section}");
        assert_eq!(page["total"], 1 + REFERENCES, "{section}");
        let next = &page["nextOffset"];
        // A compact section says so with its cursor alone.
        if detail == "full" {
            assert_eq!(
                completeness(section)["truncated"],
                !next.is_null(),
                "{section}"
            );
        }
        let rows = typed_rows(section);
        assert!(!rows.is_empty() && rows.len() <= limit, "{section}");
        if let Some(next) = next.as_u64() {
            let end = arguments["offset"].as_u64().unwrap() + rows.len() as u64;
            assert_eq!(next, end, "{section}");
        }
        arguments["offset"] = next.clone();
        arguments["expectedBasis"] = answer["basis"].clone();
        pages.push(rows);
        if next.is_null() {
            return pages;
        }
    }
}

/// #1690 (D1, D2): at a pinned basis, pages of the stream neither repeat nor skip a row,
/// whatever the limit or detail: the native call comes first, then every reference once, in
/// source order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reference_paging_pinned_pages_list_calls_then_every_reference_once() {
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::publish_repeated(true, REFERENCES);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session(ToolSet::Default);
    for (aspect, target) in [
        ("callers", "src/endpoint.rs::target"),
        ("callees", "src/lib.rs::caller"),
    ] {
        for detail in ["full", "compact"] {
            let mut streams = Vec::new();
            for limit in [1, 2, 7, 50] {
                let all = pages(&mut session, target, aspect, detail, limit);
                // A page that cut nothing on bytes lists exactly `limit` rows.
                if limit < 7 {
                    for page in &all[..all.len() - 1] {
                        assert_eq!(page.len(), limit, "{aspect} {detail}");
                    }
                }
                let mut rows: Vec<Value> = all.into_iter().flatten().collect();
                for row in &mut rows {
                    // A page marks its first native call (#1790), and only that one.
                    row["row"].as_object_mut().unwrap().remove("list");
                }
                streams.push(rows);
            }
            assert!(
                streams.windows(2).all(|pair| pair[0] == pair[1]),
                "{aspect} {detail}"
            );
            let rows = &streams[0];
            assert_eq!(rows.len(), 1 + usize::from(REFERENCES));
            assert_ne!(rows[0]["type"], "references", "{aspect} {detail}");
            assert!(
                rows[1..].iter().all(|row| row["type"] == "references"),
                "{aspect} {detail}"
            );
            let distinct: BTreeSet<_> = rows.iter().map(Value::to_string).collect();
            assert_eq!(distinct.len(), rows.len(), "no row twice");
            if detail == "full" {
                // Source order: one document, ascending spans.
                let starts: Vec<_> = rows[1..]
                    .iter()
                    .map(|row| row["row"]["range"]["start"].as_u64())
                    .collect();
                assert!(
                    starts.iter().all(Option::is_some) && starts.is_sorted(),
                    "{starts:?}"
                );
            }
        }
    }
}
