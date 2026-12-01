#![cfg(feature = "test-support")]
//! #1373: `trellis_rules_diff` through the daemon-socket MCP session, each answer validated
//! against its catalog schema.
use crate::mcp_protocol::{
    architecture_built, modern, next_reply, published_inactive_checkout, socket_session, tool,
    validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
[layers.low]\norder = 2\npaths = [\"src/low*.rs\"]\n";

/// Publish the checkout's current files as its next revision, before it is activated.
fn republish(temp: &std::path::Path, root: &std::path::Path) -> trellis::model::IndexPin {
    use trellis::store::Store;
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp, root));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.to_path_buf()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let pin = store
        .publish_native(
            &graph,
            &capture,
            &native,
            &writer,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    drop(writer);
    pin
}

/// Two retained revisions: the base has none of the upward references the head adds from
/// three files. The diff lists the new deviations, pages them by `limit`, points each at
/// explain at the head, and answers a revision the index does not hold with a typed failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_diff_pages_new_deviations_between_two_revisions() {
    let temp = tempfile::tempdir().unwrap();
    let low = |call: bool| {
        if call {
            "pub fn run() { crate::high::target(); }\n"
        } else {
            "pub fn run() {}\n"
        }
    };
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("src/lib.rs", "mod high; mod low_a; mod low_b; mod low_c;\n"),
            ("src/high.rs", "pub fn target() {}\n"),
            ("src/low_a.rs", low(false)),
            ("src/low_b.rs", low(false)),
            ("src/low_c.rs", low(false)),
            (".trellis/rules.toml", RULES),
        ],
    );
    let base = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    for file in ["src/low_a.rs", "src/low_b.rs", "src/low_c.rs"] {
        fs::write(identity.root.join(file), low(true)).unwrap();
    }
    let head = republish(temp.path(), &identity.root);
    assert!(head.index_revision > base.index_revision);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1373, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, thread) = socket_session(&identity, &registry, 1373, None);
    let mut structured = Vec::new();
    let mut next = 0;
    let mut ask = |arguments: Value, code: Option<&str>| -> Value {
        // The base is an older revision the owner builds on request: retry `building`.
        loop {
            next += 1;
            writeln!(
                client,
                "{}",
                modern(
                    json!(next),
                    "tools/call",
                    json!({"name":"trellis_rules_diff","arguments":arguments})
                )
            )
            .unwrap();
            let reply = next_reply(&mut reader);
            let envelope = reply["result"]["structuredContent"].clone();
            structured.push(json!({"name":"trellis_rules_diff","structuredContent":envelope}));
            if envelope["error"]["code"] == "building" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            tool(&reply, code, true);
            return envelope;
        }
    };
    let base_json = serde_json::to_value(base).unwrap();
    let first = ask(json!({"schemaVersion":1,"base":base_json,"limit":2}), None);
    let data = &first["data"];
    assert_eq!(first["evidenceBasis"], serde_json::to_value(head).unwrap());
    assert_eq!(data["base"], base_json);
    assert_eq!(
        data["counts"],
        json!({"new":3,"fixed":0,"unconfirmed":0,"unchanged":0,"exceptions":0})
    );
    assert_eq!(data["page"], json!({"offset":0,"nextOffset":2,"total":3}));
    assert_eq!(data["new"].as_array().unwrap().len(), 2);
    let change = &data["new"][0];
    assert_eq!(change["source"]["path"], "src/low_a.rs");
    assert_eq!(change["destination"]["path"], "src/high.rs");
    assert_eq!(change["nextCall"]["tool"], "trellis_rules_explain");
    assert_eq!(
        change["nextCall"]["arguments"]["expectedBasis"],
        serde_json::to_value(head).unwrap()
    );
    let second = ask(
        json!({"schemaVersion":1,"base":base_json,"limit":2,"offset":2}),
        None,
    );
    assert_eq!(second["data"]["new"][0]["source"]["path"], "src/low_c.rs");
    assert_eq!(second["data"]["page"]["nextOffset"], Value::Null);
    // The same pair of revisions the other way round: the three are fixed.
    let reverse = ask(
        json!({"schemaVersion":1,"base":serde_json::to_value(head).unwrap(),"expectedBasis":base_json}),
        None,
    );
    assert_eq!(reverse["data"]["counts"]["fixed"], 3);
    let missing = ask(
        json!({"schemaVersion":1,"base":{"indexGeneration":base.index_generation.to_string(),
            "indexRevision":head.index_revision + 100}}),
        Some("revision_conflict"),
    );
    assert!(missing.get("data").is_none());
    ask(json!({"schemaVersion":1}), Some("invalid_request"));
    validate_structured_content(&structured);
    drop(reader);
    drop(client);
    thread.join().unwrap().unwrap();
}
