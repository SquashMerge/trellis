#![cfg(feature = "test-support")]
//! #1267: `$unassigned` instances through the daemon-socket MCP session: `trellis_rules_check`
//! pages them under its `status` filter, `trellis_rules_explain` selects one with no
//! destination, and `trellis_rules_diff` reports a new one. Every answer is validated against
//! its catalog schema.
use crate::mcp_protocol::{
    architecture_built, classic_session, modern, next_reply, published_inactive_checkout, tool,
    validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

const RULES: &str = "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n[layers.app]\norder = 1\npaths = [\"src/app/**\"]\n";

/// Publish the checkout's current files as its next revision.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unassigned_files_page_filter_explain_and_diff_as_deviations() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("src/app/main.py", "def main():\n    pass\n"),
            ("src/new_a.py", "def a():\n    pass\n"),
            ("src/new_b.py", "def b():\n    pass\n"),
            ("tests/test_a.py", "def test_a():\n    pass\n"),
            (".trellis/rules.toml", RULES),
        ],
    );
    let base = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    fs::write(identity.root.join("src/new_c.py"), "def c():\n    pass\n").unwrap();
    let head = republish(temp.path(), &identity.root);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1267, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = classic_session(&identity, &registry, 1267, None);
    let mut structured = Vec::new();
    let mut next = 0;
    let mut ask = |name: &str, arguments: Value| -> Value {
        // A diff's base is an older revision built on request: retry `building`.
        loop {
            next += 1;
            let frame = modern(
                json!(next),
                "tools/call",
                json!({"name":name,"arguments":arguments}),
            );
            writeln!(client, "{frame}").unwrap();
            let reply = next_reply(&mut reader);
            let envelope = reply["result"]["structuredContent"].clone();
            structured.push(json!({"name":name,"structuredContent":envelope}));
            if envelope["error"]["code"] == "building" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            tool(&reply, None, true);
            return envelope["data"].clone();
        }
    };
    // Check pages the deviations one at a time under the status filter.
    let (mut offset, mut paths) = (0, Vec::new());
    loop {
        let data = ask(
            "trellis_rules_check",
            json!({"schemaVersion":1,"status":["deviates"],"limit":1,"offset":offset}),
        );
        assert_eq!(data["counts"]["deviates"], 3, "{data}");
        assert_eq!(data["page"]["total"], 3, "{data}");
        let rows = data["instances"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{data}");
        assert_eq!(rows[0]["rule"], "$unassigned", "{data}");
        assert!(rows[0]["destination"].is_null(), "{data}");
        paths.push(rows[0]["target"]["path"].as_str().unwrap().to_owned());
        match data["page"]["nextOffset"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    paths.sort();
    assert_eq!(paths, ["src/new_a.py", "src/new_b.py", "src/new_c.py"]);
    let conforming = ask(
        "trellis_rules_check",
        json!({"schemaVersion":1,"status":["conforms"]}),
    );
    assert_eq!(conforming["page"]["total"], 0, "{conforming}");
    // The diff names the file added since the base as a new deviation with no destination,
    // and its hint explains it at the head.
    let diff = ask(
        "trellis_rules_diff",
        json!({"schemaVersion":1,"base":serde_json::to_value(base).unwrap()}),
    );
    assert_eq!(diff["counts"]["new"], 1, "{diff}");
    let change = &diff["new"][0];
    assert_eq!(change["rule"], "$unassigned");
    assert_eq!(change["source"]["path"], "src/new_c.py");
    assert!(
        change["destination"].is_null() && change["sid"].is_null(),
        "{change}"
    );
    let arguments = change["nextCall"]["arguments"].clone();
    assert!(arguments.get("destination").is_none(), "{arguments}");
    assert_eq!(
        arguments["expectedBasis"],
        serde_json::to_value(head).unwrap()
    );
    let explained = ask("trellis_rules_explain", arguments);
    let rows = explained["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{explained}");
    assert_eq!(rows[0]["rule"], "$unassigned");
    assert_eq!(rows[0]["target"]["path"], "src/new_c.py");
    assert_eq!(rows[0]["status"], "deviates");
    drop(ask);
    validate_structured_content(&structured);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}
