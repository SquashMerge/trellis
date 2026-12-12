#![cfg(feature = "test-support")]
//! Native ranked reads over an MCP socket; no ranked CLI dependency.
use crate::mcp_protocol::{
    ReadGate, architecture_built, hooked_session, modern, next_reply, published_inactive_checkout,
    socket_session, tool, validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write, sync::Arc, time::Duration};
use trellis::daemon::registry::{CheckoutRegistry, CheckoutRuntime};
use trellis::store::topology::WorkspaceIdentity;

struct Checkout {
    _temp: tempfile::TempDir,
    identity: WorkspaceIdentity,
    registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    runtime: Arc<CheckoutRuntime>,
}

impl Checkout {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(
            temp.path(),
            &[
                ("one/package.json", "{\"name\":\"shared\"}"),
                ("one/a.js", "function a(x) { if (x) return 1; return 0; }"),
                ("two/package.json", "{\"name\":\"shared\"}"),
                ("two/b.js", "function b() {}"),
                ("zero/empty.js", "const noCallable = 1;"),
            ],
        );
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(989, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        let registry = Arc::new(tokio::sync::Mutex::new(registry));
        architecture_built(&registry, &identity).await;
        Self {
            _temp: temp,
            identity,
            registry,
            runtime,
        }
    }

    async fn built(&self) {
        architecture_built(&self.registry, &self.identity).await;
    }

    async fn index(&self) {
        let runtime = self.runtime.clone();
        let root = self.identity.root.clone();
        tokio::task::spawn_blocking(move || {
            runtime.cli_index(&trellis::indexer::IndexOptions::new(root))
        })
        .await
        .unwrap()
        .unwrap();
        self.built().await;
    }

    fn rules(&self, text: &str) {
        fs::create_dir_all(self.identity.root.join(".trellis")).unwrap();
        fs::write(self.identity.root.join(".trellis/rules.toml"), text).unwrap();
    }
}

fn call(id: i64, args: Value) -> Value {
    modern(
        json!(id),
        "tools/call",
        json!({"name":"trellis_metrics","arguments":args}),
    )
}

fn ask(
    client: &mut std::os::unix::net::UnixStream,
    reader: &mut std::io::BufReader<std::os::unix::net::UnixStream>,
    id: i64,
    arguments: Value,
    code: Option<&str>,
) -> Value {
    writeln!(client, "{}", call(id, arguments)).unwrap();
    let reply = next_reply(reader);
    tool(&reply, code, true);
    let envelope = reply["result"]["structuredContent"].clone();
    validate_structured_content(&[json!({"name":"trellis_metrics","structuredContent":envelope})]);
    envelope
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_ranked_apps_at_pin() {
    let checkout = Checkout::new().await;
    let (mut client, mut reader, session) =
        socket_session(&checkout.identity, &checkout.registry, 989, None);
    let mut id = 0;
    let mut query = |extra: Value, code| {
        id += 1;
        let mut arguments = json!({"schemaVersion":1,"metric":"parameters"});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        ask(&mut client, &mut reader, id, arguments, code)
    };
    let all = query(json!({}), None);
    let basis = all["evidenceBasis"].clone();
    assert_eq!(all["data"]["eligibleCount"], 2);
    let union = query(json!({"app":"shared"}), None);
    assert_eq!(union["data"]["eligibleCount"], 2);
    let exact = query(json!({"app":"one/package.json"}), None);
    assert_eq!(exact["data"]["eligibleCount"], 1);
    assert_eq!(exact["data"]["declarations"][0]["path"], "one/a.js");
    let absent = query(json!({"app":"absent"}), Some("not_found"));
    assert_eq!(
        absent["error"]["message"],
        "No app of this checkout has that name or manifest path; trellis_workspace_describe lists them"
    );
    let source = exact["data"]["declarations"][0]["sourceSetId"].clone();
    let directory = query(
        json!({"scope":"directory","sourceSetId":source,"path":"one"}),
        None,
    );
    assert_eq!(directory["data"]["eligibleCount"], 1);
    let empty = query(
        json!({"scope":"directory","sourceSetId":source,"path":"zero"}),
        None,
    );
    assert_eq!(empty["data"]["eligibleCount"], 0);
    query(
        json!({"scope":"directory","sourceSetId":source,"path":"missing"}),
        Some("not_found"),
    );
    checkout.rules(
        "version = 1\n[apps.empty]\nroots = [\"zero\"]\n[apps.authored]\nroots = [\"one\"]\n",
    );
    checkout.built().await;
    assert_eq!(
        query(json!({"app":"empty"}), None)["data"]["eligibleCount"],
        0
    );
    assert_eq!(
        query(json!({"app":"authored"}), None)["data"]["eligibleCount"],
        1
    );
    checkout.rules("invalid toml [");
    let invalid = query(json!({"app":"authored"}), Some("invalid_rules"));
    assert!(invalid["error"].get("diagnostic").is_none());
    assert_eq!(query(json!({}), None)["data"], all["data"]);
    fs::remove_file(checkout.identity.root.join(".trellis/rules.toml")).unwrap();
    fs::write(
        checkout.identity.root.join("one/package.json"),
        "{\"name\":\"renamed\"}",
    )
    .unwrap();
    fs::write(
        checkout.identity.root.join("two/package.json"),
        "{\"name\":\"other\"}",
    )
    .unwrap();
    fs::write(
        checkout.identity.root.join("one/a.js"),
        "function changed(x,y) {}\nfunction added() {}",
    )
    .unwrap();
    checkout.index().await;
    let retained = query(json!({"app":"shared","expectedBasis":basis}), None);
    assert_eq!(retained["data"], union["data"]);
    assert_eq!(retained["evidenceBasis"], basis);
    query(json!({"app":"shared"}), Some("not_found"));
    let mut future = basis.clone();
    future["indexRevision"] = json!(9007199254740991_u64);
    query(json!({"expectedBasis":future}), Some("revision_conflict"));
    let pin = trellis::model::IndexPin {
        index_generation: basis["indexGeneration"].as_str().unwrap().parse().unwrap(),
        index_revision: basis["indexRevision"].as_u64().unwrap(),
    };
    checkout.runtime.release_past_grace_for_tests(pin).unwrap();
    query(json!({"expectedBasis":basis}), Some("store_unavailable"));
    drop(query);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_ranked_validation() {
    let checkout = Checkout::new().await;
    let (mut client, mut reader, session) =
        socket_session(&checkout.identity, &checkout.registry, 989, None);
    let args = json!({"schemaVersion":1,"metric":"cognitive","min":1,"limit":1});
    let first = ask(&mut client, &mut reader, 1, args.clone(), None);
    assert_eq!(first["data"]["eligibleCount"], 2);
    assert_eq!(first["data"]["crossingCount"], 1);
    assert_eq!(first["data"]["declarations"][0]["value"], 1);
    let mut terminal = args.clone();
    terminal["offset"] = json!(1);
    ask(
        &mut client,
        &mut reader,
        4,
        terminal.clone(),
        Some("invalid_request"),
    );
    terminal["expectedBasis"] = first["evidenceBasis"].clone();
    let last = ask(&mut client, &mut reader, 2, terminal.clone(), None);
    assert_eq!(last["data"]["declarations"], json!([]));
    assert_eq!(
        last["data"]["page"],
        json!({"offset":1,"nextOffset":null,"total":1})
    );
    terminal["offset"] = json!(2);
    ask(
        &mut client,
        &mut reader,
        3,
        terminal,
        Some("range_too_large"),
    );
    for (i, bad) in [
        json!({"schemaVersion":1}),
        json!({"schemaVersion":1,"metric":"invalid"}),
        json!({"schemaVersion":1,"metric":"loc","scope":"directory"}),
        json!({"schemaVersion":1,"metric":"loc","app":null}),
        json!({"schemaVersion":1,"metric":"loc","limit":51}),
    ]
    .into_iter()
    .enumerate()
    {
        let code = if i == 4 {
            "range_too_large"
        } else {
            "invalid_request"
        };
        let failed = ask(&mut client, &mut reader, 10 + i as i64, bad, Some(code));
        assert!(failed.get("workspace").is_none());
    }
    for (i, metric) in ["cognitive", "cyclomatic", "loc", "parameters"]
        .into_iter()
        .enumerate()
    {
        let rows = ask(
            &mut client,
            &mut reader,
            20 + i as i64,
            json!({"schemaVersion":1,"metric":metric}),
            None,
        );
        assert_eq!(rows["data"]["metric"], metric);
        assert_eq!(rows["data"]["eligibleCount"], 2);
        assert_eq!(rows["data"]["crossingCount"], 2);
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_ranked_lifecycle() {
    let checkout = Checkout::new().await;
    let args = json!({"schemaVersion":1,"metric":"cognitive"});
    let gate = ReadGate::default();
    checkout
        .runtime
        .set_mcp_admitted_gate_for_tests(gate.hook());
    let (mut client, mut reader, session) =
        socket_session(&checkout.identity, &checkout.registry, 989, None);
    writeln!(client, "{}", call(1, args.clone())).unwrap();
    let held = gate.clone();
    tokio::task::spawn_blocking(move || held.await_held(1))
        .await
        .unwrap();
    checkout
        .runtime
        .advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE + Duration::from_secs(1));
    gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("deadline_exceeded"), true);
    assert!(reply["result"]["structuredContent"].get("data").is_none());
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();

    let checkout = Checkout::new().await;
    let gate = ReadGate::default();
    checkout
        .runtime
        .set_mcp_admitted_gate_for_tests(gate.hook());
    let (read_tx, read_rx) = std::sync::mpsc::sync_channel(1);
    let frames = std::sync::atomic::AtomicUsize::new(0);
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(Arc::new(move || {
            if frames.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 1 {
                let _ = read_tx.try_send(());
            }
        })),
        ..Default::default()
    };
    let (mut client, mut reader, session) =
        hooked_session(&checkout.identity, &checkout.registry, 989, None, hooks);
    writeln!(client, "{}", call(2, args)).unwrap();
    let held = gate.clone();
    tokio::task::spawn_blocking(move || held.await_held(1))
        .await
        .unwrap();
    writeln!(
        client,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}})
    )
    .unwrap();
    read_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    gate.open();
    writeln!(client, "{}", modern(json!(3), "tools/list", json!({}))).unwrap();
    assert_eq!(
        next_reply(&mut reader)["id"],
        3,
        "cancelled query must not emit evidence"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_ranked_lifecycle_building_and_retry() {
    let checkout = Checkout::new().await;
    let scheduler = checkout.runtime.browser_scheduler().unwrap();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let armed = std::sync::atomic::AtomicBool::new(true);
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| {
        if point == "resolving" && armed.swap(false, std::sync::atomic::Ordering::AcqRel) {
            let _ = entered.send(());
            held.lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        }
    }));
    checkout.rules("version = 1\n[apps.authored]\nroots = [\"one\"]\n");
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let clock = Arc::downgrade(&checkout.runtime);
    checkout
        .runtime
        .set_mcp_building_gate_for_tests(Arc::new(move || {
            clock
                .upgrade()
                .unwrap()
                .advance_mcp_clock_for_tests(Duration::from_secs(4));
        }));
    let clock = checkout.runtime.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(Arc::new(move || clock.mcp_call_clock_now_for_tests())),
        ..Default::default()
    };
    let (mut client, mut reader, session) =
        hooked_session(&checkout.identity, &checkout.registry, 989, None, hooks);
    let args = json!({"schemaVersion":1,"metric":"loc","app":"authored"});
    let building = ask(&mut client, &mut reader, 1, args.clone(), Some("building"));
    assert_eq!(building["error"]["retryable"], true);
    assert_eq!(building["error"]["retryAfterMs"], 250);
    assert!(building["error"]["currentBasis"].is_object());
    assert!(building["error"]["progress"].is_object());
    assert!(building.get("data").is_none());
    release.send(()).unwrap();
    checkout.built().await;
    let ready = ask(&mut client, &mut reader, 2, args, None);
    assert_eq!(ready["data"]["eligibleCount"], 1);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}
