#![cfg(feature = "test-support")]
//! #1373: `trellis_rules_diff` through the daemon-socket MCP session, each answer validated
//! against its catalog schema.
use crate::mcp_protocol::{
    architecture_built, classic_session, git_linked_fixture, modern, next_reply,
    published_inactive_checkout, tool, validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
[layers.low]\norder = 2\npaths = [\"src/low*.rs\"]\n";

/// Publish the checkout's current files as its next revision, before it is activated.
pub(crate) fn republish(
    temp: &std::path::Path,
    root: &std::path::Path,
) -> trellis::model::IndexPin {
    publish(temp, root, false)
}

/// Publish the checkout's current files, preparing a fresh index's queue first when `first`.
fn publish(
    temp: &std::path::Path,
    root: &std::path::Path,
    first: bool,
) -> trellis::model::IndexPin {
    use trellis::store::Store;
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp, root));
    if first {
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
    }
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
    let (mut client, mut reader, thread) = classic_session(&identity, &registry, 1373, None);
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
    // A call that named no checkout gets hints that name none.
    assert!(change["nextCall"]["arguments"].get("workspace").is_none());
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

/// One tool call and its reply, retried while the owner builds a core.
fn call(
    client: &mut std::os::unix::net::UnixStream,
    reader: &mut std::io::BufReader<std::os::unix::net::UnixStream>,
    structured: &mut Vec<Value>,
    id: &mut i64,
    name: &str,
    arguments: &Value,
) -> Value {
    loop {
        *id += 1;
        writeln!(
            client,
            "{}",
            modern(
                json!(*id),
                "tools/call",
                json!({"name":name,"arguments":arguments})
            )
        )
        .unwrap();
        let reply = next_reply(reader);
        let envelope = reply["result"]["structuredContent"].clone();
        structured.push(json!({"name":name,"structuredContent":envelope}));
        if envelope["error"]["code"] == "building" {
            std::thread::sleep(std::time::Duration::from_millis(250));
            continue;
        }
        tool(&reply, None, true);
        return envelope;
    }
}

/// #1373 review: a session launched in one checkout diffs (and checks) an explicitly
/// selected second checkout. Each `nextCall` names that checkout, so replaying it exactly
/// explains the instance at the selected checkout's pin, not the launch checkout's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn next_calls_of_a_selected_checkout_explain_at_that_checkout() {
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    for root in [&main, &linked] {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".trellis")).unwrap();
        fs::write(root.join("src/lib.rs"), "mod high; mod low_a;\n").unwrap();
        fs::write(root.join("src/high.rs"), "pub fn target() {}\n").unwrap();
        fs::write(root.join("src/low_a.rs"), "pub fn run() {}\n").unwrap();
        fs::write(root.join(".trellis/rules.toml"), RULES).unwrap();
    }
    let launch = WorkspaceIdentity::discover(Some(&main), &main)
        .unwrap()
        .attach_marker()
        .unwrap();
    let selected = WorkspaceIdentity::discover(Some(&linked), &linked)
        .unwrap()
        .attach_marker()
        .unwrap();
    // The launch checkout has an index of its own, at other pins.
    publish(temp.path(), &main, true);
    let base = publish(temp.path(), &linked, true);
    fs::write(
        linked.join("src/low_a.rs"),
        "pub fn run() { crate::high::target(); crate::high::target(); }\n",
    )
    .unwrap();
    let head = republish(temp.path(), &linked);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1374, &launch).unwrap();
    registry.select(1374, &launch, &linked).unwrap();
    let runtime = registry.activate(&selected.root_key).unwrap();
    tokio::task::spawn_blocking(move || runtime.await_architecture_for_tests())
        .await
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, thread) = classic_session(&launch, &registry, 1374, None);
    let (mut structured, mut id) = (Vec::new(), 0);
    let workspace = json!(linked.to_str().unwrap());
    let diff = call(
        &mut client,
        &mut reader,
        &mut structured,
        &mut id,
        "trellis_rules_diff",
        &json!({"schemaVersion":1,"workspace":workspace,"base":serde_json::to_value(base).unwrap()}),
    );
    assert_eq!(diff["data"]["counts"]["new"], 1, "{diff}");
    let hint = diff["data"]["new"][0]["nextCall"].clone();
    assert_eq!(hint["arguments"]["workspace"], workspace);
    assert_eq!(
        hint["arguments"]["expectedBasis"],
        serde_json::to_value(head).unwrap()
    );
    let checked = call(
        &mut client,
        &mut reader,
        &mut structured,
        &mut id,
        "trellis_rules_check",
        &json!({"schemaVersion":1,"workspace":workspace,"status":["deviates"],
            "expectedBasis":serde_json::to_value(head).unwrap()}),
    );
    let check_hint = checked["data"]["instances"][0]["nextCall"].clone();
    assert_eq!(check_hint["arguments"]["workspace"], workspace, "{checked}");
    // A pinned check's hint is anchored to that pin.
    assert_eq!(
        check_hint["arguments"]["expectedBasis"],
        serde_json::to_value(head).unwrap()
    );
    for hint in [hint, check_hint] {
        let name = hint["tool"].as_str().unwrap();
        let explained = call(
            &mut client,
            &mut reader,
            &mut structured,
            &mut id,
            name,
            &hint["arguments"],
        );
        assert_eq!(
            explained["evidenceBasis"],
            serde_json::to_value(head).unwrap()
        );
        let instance = &explained["data"]["instances"][0];
        assert_eq!(instance["status"], "deviates", "{explained}");
        assert_eq!(instance["target"]["path"], "src/low_a.rs");
        assert_eq!(instance["destination"]["path"], "src/high.rs");
    }
    validate_structured_content(&structured);
    drop(reader);
    drop(client);
    thread.join().unwrap().unwrap();
}

/// #1376 part 2: `patch` checks a proposed change before it is written. The answer comes
/// after `building` retries, from the owner's proposal slot, and a retry reads the same one;
/// a patch that does not apply is `patch_conflict`; `base` with `patch`, and a request line
/// over 16 KiB, are refused. Every answer validates against the catalog schema, and nothing
/// is written to the checkout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_diff_checks_a_proposed_patch_before_it_is_written() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("src/lib.rs", "mod high; mod low_a;\n"),
            ("src/high.rs", "pub fn target() {}\n"),
            ("src/low_a.rs", "pub fn run() {}\n"),
            (".trellis/rules.toml", RULES),
        ],
    );
    let head = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1376, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, thread) = classic_session(&identity, &registry, 1376, None);
    let (mut structured, mut id) = (Vec::new(), 0);
    let patch = "diff --git a/src/low_a.rs b/src/low_a.rs\n--- a/src/low_a.rs\n+++ b/src/low_a.rs\n@@ -1 +1 @@\n-pub fn run() {}\n+pub fn run() { crate::high::target(); }\n";
    let answer = call(
        &mut client,
        &mut reader,
        &mut structured,
        &mut id,
        "trellis_rules_diff",
        &json!({"schemaVersion":1,"patch":patch}),
    );
    let head_json = serde_json::to_value(head).unwrap();
    assert_eq!(answer["evidenceBasis"], head_json);
    let data = &answer["data"];
    assert_eq!(data["base"], head_json);
    assert_eq!(
        data["counts"],
        json!({"new":1,"fixed":0,"unconfirmed":0,"unchanged":0,"exceptions":0}),
        "{answer}"
    );
    let new = &data["new"][0];
    assert_eq!(new["source"]["path"], "src/low_a.rs");
    assert_eq!(new["destination"]["path"], "src/high.rs");
    assert!(new.get("nextCall").is_none());
    assert_eq!(
        data["proposal"]["files"],
        json!([{"path":"src/low_a.rs","language":"rust","change":"modified","evaluated":"source"}])
    );
    assert_eq!(data["proposal"]["digest"].as_str().unwrap().len(), 64);
    // A retry with the same patch and the head as its basis reads the same answer.
    let again = call(
        &mut client,
        &mut reader,
        &mut structured,
        &mut id,
        "trellis_rules_diff",
        &json!({"schemaVersion":1,"patch":patch,"expectedBasis":head_json}),
    );
    assert_eq!(again["data"], answer["data"]);
    let mut refused = |arguments: Value, code: &str| -> Value {
        id += 1;
        writeln!(
            client,
            "{}",
            modern(
                json!(id),
                "tools/call",
                json!({"name":"trellis_rules_diff","arguments":arguments})
            )
        )
        .unwrap();
        let reply = next_reply(&mut reader);
        structured.push(json!({"name":"trellis_rules_diff",
            "structuredContent":reply["result"]["structuredContent"]}));
        tool(&reply, Some(code), true);
        reply["result"]["structuredContent"].clone()
    };
    let conflict = refused(
        json!({"schemaVersion":1,"patch":patch.replace("-pub fn run() {}", "-pub fn walk() {}")}),
        "patch_conflict",
    );
    assert_eq!(conflict["error"]["retryable"], false);
    assert!(
        conflict["error"]["message"]
            .as_str()
            .unwrap()
            .contains("file section 1, hunk 1"),
        "{conflict}"
    );
    let both = refused(
        json!({"schemaVersion":1,"patch":patch,"base":head_json}),
        "invalid_request",
    );
    assert!(both.get("data").is_none());
    let malformed = refused(
        json!({"schemaVersion":1,"patch":"not a patch\n"}),
        "invalid_request",
    );
    assert_eq!(
        malformed["error"]["message"],
        "Invalid patch: patch line 1: expected a `diff --git` line"
    );
    // A request line over 16 KiB is refused before any tool runs.
    id += 1;
    let long = format!(
        "{patch}+// {}\n",
        "x".repeat(trellis::rules::MCP_PATCH_BYTES)
    );
    writeln!(
        client,
        "{}",
        modern(
            json!(id),
            "tools/call",
            json!({"name":"trellis_rules_diff","arguments":{"schemaVersion":1,"patch":long}})
        )
    )
    .unwrap();
    let oversized = next_reply(&mut reader);
    assert_eq!(oversized["error"]["code"], -32600, "{oversized}");
    validate_structured_content(&structured);
    // Nothing was written.
    assert_eq!(
        fs::read_to_string(identity.root.join("src/low_a.rs")).unwrap(),
        "pub fn run() {}\n"
    );
    let store = trellis::testing::retry_admission(|| {
        trellis::store::Store::open_for_tests(temp.path(), &identity.root)
    });
    assert_eq!(store.index_baseline().unwrap(), head);
    drop(reader);
    drop(client);
    thread.join().unwrap().unwrap();
}

/// #1569, slice 4: a read decides its nested apps from the revision it reads. At an older
/// retained pin, a nested workspace the head has since dropped is still that pin's app, under
/// its own rules file; at the head its files are the root file's. A diff evaluates each side
/// under its own revision's bundle, so the nested deviation is fixed, not lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_pin_keeps_the_nested_apps_it_had() {
    let temp = tempfile::tempdir().unwrap();
    let package = |name: &str, tables: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
    };
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("Cargo.toml", &outer),
            ("src/main.rs", "fn main() {}\n"),
            ("inner/Cargo.toml", &inner),
            (
                "inner/src/lib.rs",
                "pub mod a;\npub fn run() {\n    a::go();\n}\n",
            ),
            ("inner/src/a.rs", "pub fn go() {}\n"),
            (
                ".trellis/rules.toml",
                "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n",
            ),
            (
                "inner/.trellis/rules.toml",
                "version = 1\n[layers.visible]\norder = 2\npaths = [\"src/lib.rs\"]\n\
                 [layers.tooling]\norder = 1\npaths = [\"src/a.rs\"]\n",
            ),
        ],
    );
    let base = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    // The head makes `inner` a member of the root workspace: no nested app any more.
    fs::write(
        identity.root.join("Cargo.toml"),
        package("outer", "[workspace]\nmembers = [\"inner\"]\n"),
    )
    .unwrap();
    fs::write(identity.root.join("inner/Cargo.toml"), package("inner", "")).unwrap();
    let head = republish(temp.path(), &identity.root);
    assert!(head.index_revision > base.index_revision);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(15694, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, thread) = classic_session(&identity, &registry, 15694, None);
    let mut structured = Vec::new();
    let mut next = 0;
    let mut ask = |name: &str, arguments: Value| -> Value {
        // An older revision is computed on request: retry `building`.
        loop {
            next += 1;
            writeln!(
                client,
                "{}",
                modern(
                    json!(next),
                    "tools/call",
                    json!({"name":name,"arguments":arguments})
                )
            )
            .unwrap();
            let reply = next_reply(&mut reader);
            let envelope = reply["result"]["structuredContent"].clone();
            structured.push(json!({"name":name,"structuredContent":envelope}));
            if envelope["error"]["code"] == "building" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            tool(&reply, None, true);
            return envelope;
        }
    };
    let pair = |check: &Value| -> Value {
        check["data"]["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["rule"] == "$layers"
                    && row["target"]["path"] == "inner/src/lib.rs"
                    && row["destination"]["path"] == "inner/src/a.rs"
            })
            .cloned()
            .unwrap_or_else(|| panic!("{check}"))
    };
    let base_json = serde_json::to_value(base).unwrap();
    let old = ask(
        "trellis_rules_check",
        json!({"schemaVersion":1,"expectedBasis":base_json}),
    );
    let row = pair(&old);
    assert_eq!(
        (
            &row["sourceLayer"],
            &row["destinationLayer"],
            &row["status"]
        ),
        (
            &json!("inner:visible"),
            &json!("inner:tooling"),
            &json!("deviates")
        )
    );
    let now = ask("trellis_rules_check", json!({"schemaVersion":1}));
    let row = pair(&now);
    assert_eq!(
        (&row["sourceLayer"], &row["status"]),
        (&json!("all"), &json!("conforms"))
    );
    assert_ne!(
        old["data"]["rulesFile"]["contentHash"],
        now["data"]["rulesFile"]["contentHash"]
    );
    let diff = ask(
        "trellis_rules_diff",
        json!({"schemaVersion":1,"base":base_json}),
    );
    assert_eq!(diff["data"]["counts"]["fixed"], 1, "{diff}");
    validate_structured_content(&structured);
    drop(reader);
    drop(client);
    thread.join().unwrap().unwrap();
}
