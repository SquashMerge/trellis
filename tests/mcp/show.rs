#![cfg(feature = "test-support")]
//! `trellis_show` (#818) end to end in one daemon process: MCP calls on a daemon session and
//! the browser's status routes share one checkout registry, as `trellis serve` shares them.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use trellis::daemon::registry::{CheckoutOptions, CheckoutRegistry};
use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn browser(app: &axum::Router, path: &str) -> Value {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(path)
                .header("host", "127.0.0.1:7331")
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK, "{path}");
    serde_json::from_slice(&to_bytes(response.into_body(), 4 << 20).await.unwrap()).unwrap()
}

/// One legacy MCP session on a socket pair, served by the daemon's own coordinator.
struct Session {
    writer: std::os::unix::net::UnixStream,
    reader: BufReader<std::os::unix::net::UnixStream>,
    next: u64,
}
impl Session {
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let frame = json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params});
        self.writer
            .write_all(format!("{frame}\n").as_bytes())
            .unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.next, "{reply}");
        reply
    }
    fn show(&mut self, arguments: Value) -> Value {
        let reply = self.ask(
            "tools/call",
            json!({"name":"trellis_show","arguments":arguments}),
        );
        reply["result"]["structuredContent"].clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn show_checks_targets_records_one_latest_request_and_answers_typed_outcomes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(
        root.join("a.js"),
        "function Owner() { return Target(); }\nfunction Target() { return 1; }\nclass Shape {\n  area() { return 2; }\n}\n",
    )
    .unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root).unwrap();
    let roots =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(roots);
    registry
        .register(&identity, CheckoutOptions(json!({})))
        .unwrap();
    registry.attach_launch(1, &identity).unwrap();
    let registry = Arc::new(tokio::sync::Mutex::new(registry));
    let app = trellis::http::ProvisionedBrowser::new(
        registry.clone(),
        TOKEN.to_owned(),
        "127.0.0.1:7331".parse().unwrap(),
    )
    .unwrap()
    .router();
    let prefix = format!("/api/checkouts/{}", identity.root_key);
    let (server, client) = std::os::unix::net::UnixStream::pair().unwrap();
    // This session's own `launch_final` barrier, armed only while a call is
    // held there: never process environment that the other tests in this
    // binary read (#869).
    let phase = temp.path().join("phase.sock");
    let barrier = trellis::testing::PhaseBarrier::new("", &phase);
    let workspace = trellis::mcp::OpenedWorkspace::new(identity)
        .with_transport_hooks_for_tests(trellis::mcp::TransportHooksForTests {
            scope: trellis::testing::FixtureScope {
                phase: Some(barrier.clone()),
                git: None,
            },
            ..Default::default()
        })
        .with_call_workers_for_tests(Default::default());
    let handle = tokio::runtime::Handle::current();
    let served = {
        let registry = registry.clone();
        tokio::task::spawn_blocking(move || {
            trellis::mcp::run_socket(workspace, server, registry, 1, handle)
        })
    };
    let pairs = tokio::task::spawn_blocking(move || {
        let mut mcp = Session {
            writer: client.try_clone().unwrap(),
            reader: BufReader::new(client),
            next: 0,
        };
        mcp.ask(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"show-test","version":"1"}}),
        );
        mcp.writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .unwrap();
        // Describe starts indexing. Wait for the first published head over MCP only: no
        // viewer has read status yet.
        mcp.ask(
            "tools/call",
            json!({"name":"trellis_workspace_describe","arguments":{"schemaVersion":1}}),
        );
        let started = std::time::Instant::now();
        // Each name is found by its own query: a shared substring query may rank one out.
        let mut id = |name: &str| loop {
            let found = mcp.ask(
                "tools/call",
                json!({"name":"trellis_find_symbols","arguments":{"schemaVersion":1,"query":name}}),
            )["result"]["structuredContent"]
                .clone();
            let symbol = found["data"]["symbols"]
                .as_array()
                .and_then(|symbols| symbols.iter().find(|symbol| symbol["name"] == name))
                .map(|symbol| symbol["symbolId"].as_str().unwrap().to_owned());
            if found["catchingUp"] == false
                && let Some(symbol) = symbol
            {
                break symbol;
            }
            assert!(started.elapsed() < trellis::testing::HANG_BACKSTOP, "{found}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let (owner, shape, area) = (id("Owner"), id("Shape"), id("area"));
        let mut pairs = Vec::new();
        let mut show = |mcp: &mut Session, arguments: Value| {
            let answer = mcp.show(arguments);
            pairs.push(json!({"name":"trellis_show","structuredContent":answer.clone()}));
            answer
        };
        let sequence = json!({"schemaVersion":1,"view":"sequence","symbolId":owner});
        let no_viewer = show(&mut mcp, sequence.clone());
        (mcp, owner, shape, area, sequence, no_viewer, pairs)
    })
    .await
    .unwrap();
    let (mut mcp, owner, shape, area, sequence, no_viewer, mut pairs) = pairs;
    assert_eq!(no_viewer["data"]["outcome"], "no_viewer", "{no_viewer}");
    assert_eq!(no_viewer["data"]["generation"], Value::Null);
    let basis = no_viewer["evidenceBasis"].clone();
    // The browser's first poll is a viewer; no_viewer recorded nothing.
    let status = browser(&app, &format!("{prefix}/status")).await;
    assert_eq!(status["viewRequest"], Value::Null, "{status}");
    assert_eq!(status["revision"], basis);

    let mut ask = |mcp: Session, arguments: Value| {
        let (answer, mcp) = std::thread::spawn(move || {
            let mut mcp = mcp;
            (mcp.show(arguments), mcp)
        })
        .join()
        .unwrap();
        pairs.push(json!({"name":"trellis_show","structuredContent":answer.clone()}));
        (answer, mcp)
    };
    let (shown, next) = ask(mcp, sequence.clone());
    mcp = next;
    assert_eq!(shown["data"]["outcome"], "recorded", "{shown}");
    let first = shown["data"]["generation"].as_u64().unwrap();
    let head = browser(&app, &format!("{prefix}/status/head")).await;
    assert_eq!(
        head["viewRequest"],
        json!({"generation":first,"view":"sequence","symbolId":owner,"revision":basis}),
        "status/head publishes the request"
    );

    // Each later target replaces it under a newer generation.
    let (class, next) = ask(
        mcp,
        json!({"schemaVersion":1,"view":"class","symbolId":area}),
    );
    mcp = next;
    assert_eq!(class["data"]["outcome"], "recorded", "{class}");
    let second = class["data"]["generation"].as_u64().unwrap();
    assert!(second > first);
    let (source, next) = ask(
        mcp,
        json!({"schemaVersion":1,"view":"source","path":"a.js","line":3,"expectedBasis":basis}),
    );
    mcp = next;
    assert_eq!(source["data"]["outcome"], "recorded", "{source}");
    let third = source["data"]["generation"].as_u64().unwrap();
    assert!(third > second);
    let status = browser(&app, &format!("{prefix}/status")).await;
    assert_eq!(
        status["viewRequest"],
        json!({"generation":third,"view":"source","path":"a.js","line":3,"revision":basis})
    );

    // Typed refusals record nothing.
    let other = json!({"indexGeneration":basis["indexGeneration"],
        "indexRevision":basis["indexRevision"].as_u64().unwrap() + 1});
    let refusals = [
        (
            json!({"schemaVersion":1,"view":"sequence","symbolId":owner,"expectedBasis":other}),
            "stale",
        ),
        (
            json!({"schemaVersion":1,"view":"sequence","symbolId":format!("sid:v1:{}", "0".repeat(32))}),
            "not_found",
        ),
        (
            json!({"schemaVersion":1,"view":"class","lookupKey":"a.js::Missing"}),
            "not_found",
        ),
        (
            json!({"schemaVersion":1,"view":"source","path":"missing.js","line":1}),
            "not_found",
        ),
        (
            json!({"schemaVersion":1,"view":"sequence","symbolId":shape}),
            "invalid",
        ),
        (
            json!({"schemaVersion":1,"view":"class","symbolId":owner}),
            "invalid",
        ),
        (
            json!({"schemaVersion":1,"view":"source","path":"a.js","line":99}),
            "invalid",
        ),
    ];
    for (arguments, outcome) in refusals {
        let (answer, next) = ask(mcp, arguments.clone());
        mcp = next;
        assert_eq!(answer["data"]["outcome"], outcome, "{arguments}: {answer}");
        assert_eq!(answer["data"]["generation"], Value::Null);
        assert_eq!(
            answer["evidenceBasis"], basis,
            "the admitted basis, to read again at"
        );
    }
    // #824: the launch root's final identity check runs at the call's send. A root that
    // changed there is `root_changed`, and the show it would have answered is never
    // recorded. The control releases the same pause with the root intact.
    let marker = root.join(".git/trellis/workspace-id");
    let target = json!({"schemaVersion":1,"view":"source","path":"a.js","line":2});
    for drift in [true, false] {
        // The marker is moved aside and back, so the restored checkout keeps its identity.
        let aside = marker.with_extension("aside");
        let arguments = target.clone();
        let call = move || (mcp.show(arguments), mcp);
        let (answer, next) = paused_at_launch_final(call, (&phase, &barrier), || {
            if drift {
                std::fs::rename(&marker, &aside).unwrap();
            }
        });
        if drift {
            std::fs::rename(&aside, &marker).unwrap();
        }
        mcp = next;
        let status = browser(&app, &format!("{prefix}/status")).await;
        if drift {
            assert_eq!(answer["error"]["code"], "root_changed", "{answer}");
            assert!(answer.get("data").is_none());
            assert_eq!(
                status["viewRequest"]["generation"], third,
                "a failed call records nothing"
            );
        } else {
            assert_eq!(answer["data"]["outcome"], "recorded", "{answer}");
            let generation = answer["data"]["generation"].as_u64().unwrap();
            assert!(generation > third);
            assert_eq!(status["viewRequest"]["generation"], generation);
            assert_eq!(status["viewRequest"]["line"], 2);
        }
        pairs.push(json!({"name":"trellis_show","structuredContent":answer}));
    }
    // A malformed target is the shared argument failure, before any read.
    let malformed = std::thread::spawn(move || {
        let answer = mcp.show(json!({"schemaVersion":1,"view":"source","symbolId":owner}));
        (answer, mcp)
    })
    .join()
    .unwrap();
    assert_eq!(malformed.0["error"]["code"], "invalid_request");
    pairs.push(json!({"name":"trellis_show","structuredContent":malformed.0.clone()}));
    drop(malformed.1);
    let status = browser(&app, &format!("{prefix}/status")).await;
    assert_eq!(
        status["viewRequest"]["line"], 2,
        "only the control's show replaced the request; no refusal did"
    );
    assert!(status["viewRequest"]["generation"].as_u64().unwrap() > third);

    // Every answer validates against the catalog's closed output schema.
    crate::mcp_protocol::validate_structured_content(&pairs);
    served.await.unwrap().unwrap();
}

/// One `trellis_show` call held at the coordinator's `launch_final` phase, the send-time root
/// check; `mutate` runs while the call is held.
fn paused_at_launch_final<Answer: Send + 'static>(
    call: impl FnOnce() -> Answer + Send + 'static,
    (socket, barrier): (&std::path::Path, &trellis::testing::PhaseBarrier),
    mutate: impl FnOnce(),
) -> Answer {
    use std::io::Read;
    let _ = std::fs::remove_file(socket);
    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    barrier.set_stages("launch_final");
    let call = std::thread::spawn(call);
    let mut held = trellis::testing::accept_within_backstop(&listener);
    let mut stage = [0u8; 13];
    held.read_exact(&mut stage).unwrap();
    assert_eq!(&stage, b"launch_final\n");
    mutate();
    held.write_all(&[1]).unwrap();
    let answer = call.join().unwrap();
    barrier.set_stages("");
    answer
}

/// #824: a show is recorded only at its call's final successful send decision. Each call is
/// held at the coordinator's `send_decision` hook; the deadline case then passes its deadline
/// on the transport clock, the cancel case has its cancel read, and the control is released
/// unchanged. A source line over the 16 KiB read cap is the typed `invalid` outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn show_records_only_at_a_successful_send_decision() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("a.js"), "function Owner() { return 1; }\n").unwrap();
    std::fs::write(
        root.join("long.js"),
        format!("//{}\nfunction Short() {{}}\n", "x".repeat(16_384)),
    )
    .unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root).unwrap();
    let key = identity.root_key.clone();
    let mut registry = CheckoutRegistry::with_roots(TopologyRoots::isolated_for_tests(
        temp.path().join("cache"),
        temp.path().join("data"),
    ));
    registry
        .register(&identity, CheckoutOptions(json!({})))
        .unwrap();
    registry.attach_launch(1, &identity).unwrap();
    let registry = Arc::new(tokio::sync::Mutex::new(registry));
    // The transport clock reads real time until a held call freezes it at its acceptance.
    let frozen = Arc::new(Mutex::new(None::<Instant>));
    let skew = Arc::new(AtomicU64::new(0));
    let hold = Arc::new(AtomicBool::new(false));
    let counted = Arc::new(AtomicBool::new(false));
    let (entered, at_decision): (SyncSender<()>, Receiver<()>) = sync_channel(1);
    let (release, released) = sync_channel::<()>(1);
    let released = Mutex::new(released);
    let (frame, framed) = sync_channel::<()>(4);
    let hooks = trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some({
            let (frozen, skew) = (frozen.clone(), skew.clone());
            Arc::new(move || match *frozen.lock().unwrap() {
                Some(base) => base + Duration::from_millis(skew.load(Ordering::SeqCst)),
                None => Instant::now(),
            })
        }),
        send_decision: Some({
            let hold = hold.clone();
            Arc::new(move |_id| {
                if hold.swap(false, Ordering::SeqCst) {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                }
            })
        }),
        frame_read: Some({
            let counted = counted.clone();
            Arc::new(move || {
                if counted.swap(false, Ordering::SeqCst) {
                    frame.send(()).unwrap();
                }
            })
        }),
        ..Default::default()
    };
    let workspace = trellis::mcp::OpenedWorkspace::new(identity)
        .with_transport_hooks_for_tests(hooks)
        .with_call_workers_for_tests(Default::default());
    let (server, client) = std::os::unix::net::UnixStream::pair().unwrap();
    let served = {
        let (registry, handle) = (registry.clone(), tokio::runtime::Handle::current());
        tokio::task::spawn_blocking(move || {
            trellis::mcp::run_socket(workspace, server, registry, 1, handle)
        })
    };
    tokio::task::spawn_blocking(move || {
        let mut mcp = Session {
            writer: client.try_clone().unwrap(),
            reader: BufReader::new(client),
            next: 0,
        };
        mcp.ask(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"show-test","version":"1"}}),
        );
        mcp.writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .unwrap();
        mcp.ask(
            "tools/call",
            json!({"name":"trellis_workspace_describe","arguments":{"schemaVersion":1}}),
        );
        let started = Instant::now();
        loop {
            let found = mcp.ask(
                "tools/call",
                json!({"name":"trellis_find_symbols","arguments":{"schemaVersion":1,"query":"Short"}}),
            )["result"]["structuredContent"]
                .clone();
            if found["catchingUp"] == false
                && found["data"]["symbols"]
                    .as_array()
                    .is_some_and(|symbols| !symbols.is_empty())
            {
                break;
            }
            assert!(started.elapsed() < trellis::testing::HANG_BACKSTOP, "{found}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let runtime = registry.blocking_lock().runtime(&key).unwrap();
        runtime.view_requests().note_viewer(Instant::now());
        let requests = || runtime.view_requests().status_json();

        // Long line: typed `invalid`, not a range failure; the control's next line shows.
        let long = mcp.show(json!({"schemaVersion":1,"view":"source","path":"long.js","line":1}));
        assert_eq!(long["data"]["outcome"], "invalid", "{long}");
        assert!(long.get("error").is_none());
        assert_eq!(requests(), Value::Null);
        let short = mcp.show(json!({"schemaVersion":1,"view":"source","path":"long.js","line":2}));
        assert_eq!(short["data"]["outcome"], "recorded", "{short}");
        let before = requests();
        assert_eq!(before["generation"], short["data"]["generation"]);

        let target = json!({"name":"trellis_show","arguments":
            {"schemaVersion":1,"view":"source","path":"a.js","line":1}});
        let held = |mcp: &mut Session| {
            mcp.next += 1;
            let frame = json!({"jsonrpc":"2.0","id":mcp.next,"method":"tools/call","params":target});
            *frozen.lock().unwrap() = Some(Instant::now());
            skew.store(0, Ordering::SeqCst);
            hold.store(true, Ordering::SeqCst);
            mcp.writer.write_all(format!("{frame}\n").as_bytes()).unwrap();
            at_decision.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
            assert_eq!(requests(), before, "nothing is recorded before the send decision");
            mcp.next
        };
        let reply = |mcp: &mut Session| {
            let mut line = String::new();
            mcp.reader.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };

        // Deadline: the held call's deadline passes before its send decision.
        let id = held(&mut mcp);
        skew.store(6_000, Ordering::SeqCst);
        release.send(()).unwrap();
        let answer = reply(&mut mcp);
        assert_eq!(answer["id"], id);
        assert_eq!(
            answer["result"]["structuredContent"]["error"]["code"],
            "deadline_exceeded",
            "{answer}"
        );
        assert_eq!(requests(), before, "a deadline answer records nothing");

        // Cancel: the cancel is read before the held call's send decision, so the call is
        // never answered; a later call's reply proves the decision was made.
        let id = held(&mut mcp);
        counted.store(true, Ordering::SeqCst);
        mcp.writer
            .write_all(
                format!(
                    "{}\n",
                    json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})
                )
                .as_bytes(),
            )
            .unwrap();
        framed.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
        release.send(()).unwrap();
        *frozen.lock().unwrap() = None;
        let after = mcp.ask("tools/list", json!({}));
        assert!(after["result"]["tools"].is_array(), "{after}");
        assert_eq!(requests(), before, "a cancelled call records nothing");

        // Control: the same held call, released unchanged, records exactly its answer.
        let id = held(&mut mcp);
        release.send(()).unwrap();
        let answer = reply(&mut mcp);
        assert_eq!(answer["id"], id);
        let data = &answer["result"]["structuredContent"]["data"];
        assert_eq!(data["outcome"], "recorded", "{answer}");
        assert_eq!(requests()["generation"], data["generation"]);
        assert!(data["generation"].as_u64() > before["generation"].as_u64());
        assert_eq!(requests()["path"], "a.js");
        *frozen.lock().unwrap() = None;
    })
    .await
    .unwrap();
    served.await.unwrap().unwrap();
}

/// #1869: `preview`'s show takes an Explore target, with #818's outcomes and side effect. A
/// missed or ambiguous target carries candidates that a call can pass back, and records
/// nothing; so does a file that is not indexed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preview_shows_explore_targets_with_the_same_outcomes_and_side_effect() {
    use crate::explore_catalog::Checkout;
    use trellis::mcp::catalog::{OutputSchemas, ToolSet, advertised};
    let mut files = vec![
        (
            "a.js".to_owned(),
            "function Owner() { return Target(); }\nfunction Target() { return 1; }\nclass Shape {\n  area() { return 2; }\n}\n",
        ),
        (
            "Cargo.toml".to_owned(),
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs".to_owned(), "mod outside;\n"),
        ("src/outside.rs".to_owned(), "pub fn outside() {}\n"),
        ("twin/a.js".to_owned(), "function Twin() {}\n"),
        ("twin/b.js".to_owned(), "function Twin() {}\n"),
    ];
    files.extend((0..6).map(|at| (format!("many/{at}.js"), "function Many() {}\n")));
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), *text))
        .collect();
    let checkout = Checkout::with_files(&files).await;
    let phases = tempfile::tempdir().unwrap();
    let phase = phases.path().join("phase.sock");
    let barrier = trellis::testing::PhaseBarrier::new("", &phase);
    let mut session = checkout.hooked(
        ToolSet::Preview,
        trellis::mcp::TransportHooksForTests {
            scope: trellis::testing::FixtureScope {
                phase: Some(barrier.clone()),
                git: None,
            },
            ..Default::default()
        },
    );
    let app = trellis::http::ProvisionedBrowser::new(
        checkout.registry.clone(),
        TOKEN.to_owned(),
        "127.0.0.1:7331".parse().unwrap(),
    )
    .unwrap()
    .router();
    let status_path = format!("/api/checkouts/{}/status", checkout.identity.root_key);
    let schema = |schemas| {
        advertised(schemas, ToolSet::Preview)
            .into_iter()
            .find(|entry| entry["name"] == "trellis_show")
            .unwrap()["outputSchema"]
            .clone()
    };
    let (full, envelope) = (schema(OutputSchemas::Full), schema(OutputSchemas::Envelope));
    let mut pairs = Vec::new();
    let mut show = |session: &mut crate::explore_catalog::Session, fields: Value| {
        let mut arguments = json!({"schemaVersion":1});
        for (key, value) in fields.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        let answer = session.ask("trellis_show", arguments);
        // `preview` lacks every classic tool, so no message may name one (#1744 §5).
        crate::explore_rules::names_only_explore(&answer);
        pairs.push(
            json!({"name":"trellis_show","structuredContent":answer.clone(),
            "fullSchema":full,"advertisedSchema":envelope}),
        );
        answer
    };

    let owner = json!({"target":"a.js::Owner"});
    let no_viewer = show(&mut session, owner.clone());
    assert_eq!(no_viewer["data"]["outcome"], "no_viewer", "{no_viewer}");
    assert_eq!(no_viewer["data"]["generation"], Value::Null);
    assert!(no_viewer["data"].get("candidates").is_none());
    let basis = no_viewer["evidenceBasis"].clone();
    let status = browser(&app, &status_path).await;
    assert_eq!(status["viewRequest"], Value::Null, "{status}");

    // Each selector Explore resolves to a symbol or file is recorded as its view's request.
    // Only a full answer carries the syntax ID (#1852).
    let explored = json!({"schemaVersion":1,"target":"a.js::Owner","detail":"full"});
    let owner_id = session.explore(explored)["data"]["resolved"]["identity"]["syntaxId"].clone();
    assert!(owner_id.is_string());
    let mut last = 0;
    for (arguments, view, expected) in [
        (owner.clone(), "sequence", json!({"symbolId":owner_id})),
        (
            json!({"target":owner_id,"kind":"symbol","view":"sequence"}),
            "sequence",
            json!({"symbolId":owner_id}),
        ),
        (
            json!({"target":"a.js::Shape","view":"class"}),
            "class",
            json!({}),
        ),
        // A module path resolves through the architecture core, as Explore's does.
        (json!({"target":"outside::outside"}), "sequence", json!({})),
        (
            json!({"target":"a.js","line":3,"expectedBasis":basis}),
            "source",
            json!({"path":"a.js","line":3}),
        ),
    ] {
        let shown = show(&mut session, arguments.clone());
        assert_eq!(shown["data"]["outcome"], "recorded", "{arguments}: {shown}");
        assert_eq!(shown["data"]["view"], view);
        assert!(shown["data"].get("candidates").is_none());
        let generation = shown["data"]["generation"].as_u64().unwrap();
        assert!(generation > last);
        last = generation;
        let request = browser(&app, &status_path).await["viewRequest"].clone();
        assert_eq!(request["generation"], generation);
        assert_eq!(request["view"], view);
        assert_eq!(request["revision"], basis);
        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(&request[key], value, "{request}");
        }
    }

    // Refusals record nothing. Only a missed or ambiguous target carries candidates.
    let other = json!({"indexGeneration":basis["indexGeneration"],
        "indexRevision":basis["indexRevision"].as_u64().unwrap() + 1});
    std::fs::write(checkout.identity.root.join("notes.txt"), "not indexed\n").unwrap();
    for (arguments, outcome, candidates) in [
        // The pin is checked before the target's existence.
        (
            json!({"target":"a.js::Ownr","expectedBasis":other}),
            "stale",
            None,
        ),
        (json!({"target":"a.js::Ownr"}), "not_found", Some("symbol")),
        (
            json!({"target":"aa.js","kind":"file","line":1}),
            "not_found",
            Some("file"),
        ),
        // Files Explore answers prospective rules for, on disk or not, are never shown.
        (
            json!({"target":"src/new.rs","kind":"file","line":1}),
            "not_found",
            Some(""),
        ),
        (
            json!({"target":"notes.txt","kind":"file","line":1}),
            "not_found",
            Some(""),
        ),
        // A directory is an Explore target, but not one it shows.
        (json!({"target":"twin"}), "not_found", Some("")),
        (json!({"target":"Twin"}), "invalid", Some("symbol")),
        (json!({"target":"Many"}), "invalid", Some("symbol")),
        (json!({"target":"a.js::Shape"}), "invalid", None),
        (
            json!({"target":"a.js::Owner","view":"class"}),
            "invalid",
            None,
        ),
        (json!({"target":"a.js","line":99}), "invalid", None),
        // A target of the other kind than the arguments ask for.
        (json!({"target":"a.js"}), "invalid", None),
        (json!({"target":"a.js::Owner","line":1}), "invalid", None),
    ] {
        let answer = show(&mut session, arguments.clone());
        assert_eq!(answer["data"]["outcome"], outcome, "{arguments}: {answer}");
        assert_eq!(answer["data"]["generation"], Value::Null);
        assert_eq!(answer["evidenceBasis"], basis);
        let listed = answer["data"].get("candidates");
        assert_eq!(listed.is_some(), candidates.is_some(), "{answer}");
        if let Some(kind) = candidates {
            let listed = listed.unwrap().as_array().unwrap();
            assert!(listed.len() <= 5);
            assert!(
                listed
                    .iter()
                    .all(|row| row["kind"] == "symbol" || row["kind"] == "file"),
                "{answer}"
            );
            assert!(
                listed
                    .iter()
                    .all(|row| row["target"] != "notes.txt" && row["target"] != "src/new.rs"),
                "{answer}"
            );
            assert!(
                kind.is_empty() || listed.iter().any(|row| row["kind"] == kind),
                "{answer}"
            );
        }
    }
    assert_eq!(
        browser(&app, &status_path).await["viewRequest"]["generation"],
        last,
        "no refusal recorded a request"
    );

    // An indexed file asked for as a symbol is a miss of that kind only.
    let other_kind = show(&mut session, json!({"target":"a.js","kind":"symbol"}));
    assert_eq!(other_kind["data"]["outcome"], "not_found", "{other_kind}");
    let message = other_kind["data"]["message"].as_str().unwrap();
    assert!(message.contains("of that `kind`"), "{message}");

    // An ambiguous target lists its matches by ID and key, at most five; one resolves alone.
    let twins = show(&mut session, json!({"target":"Twin"}));
    let labels: Vec<_> = twins["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["twin/a.js::Twin", "twin/b.js::Twin"], "{twins}");
    let many = show(&mut session, json!({"target":"Many"}));
    assert_eq!(many["data"]["candidates"].as_array().unwrap().len(), 5);
    assert!(
        many["data"]["message"]
            .as_str()
            .unwrap()
            .contains("the first five"),
        "{many}"
    );
    let mut one = twins["data"]["candidates"][1].clone();
    one.as_object_mut().unwrap().remove("label");
    let shown = show(&mut session, one);
    assert_eq!(shown["data"]["outcome"], "recorded", "{shown}");
    last = shown["data"]["generation"].as_u64().unwrap();

    // #824's send decision holds here too: a root that changed at the final check is
    // `root_changed`, and nothing is recorded.
    let marker = checkout.identity.root.join(".git/trellis/workspace-id");
    let aside = marker.with_extension("aside");
    let call = move || {
        let answer = session.ask(
            "trellis_show",
            json!({"schemaVersion":1,"target":"a.js","line":2}),
        );
        (answer, session)
    };
    let (failed, mut session) = paused_at_launch_final(call, (&phase, &barrier), || {
        std::fs::rename(&marker, &aside).unwrap();
    });
    std::fs::rename(&aside, &marker).unwrap();
    assert_eq!(failed["error"]["code"], "root_changed", "{failed}");
    let request = browser(&app, &status_path).await["viewRequest"].clone();
    assert_eq!(request["generation"], last, "a failed call records nothing");

    // Each set takes its own contract's arguments only.
    let classic = json!({"view":"source","path":"a.js","line":2});
    let refused = show(&mut session, classic.clone());
    assert_eq!(refused["error"]["code"], "invalid_request", "{refused}");
    let mut classic = classic;
    classic["schemaVersion"] = json!(1);
    for set in [ToolSet::Default, ToolSet::All] {
        let mut session = checkout.session(set);
        let shown = session.ask("trellis_show", classic.clone());
        assert_eq!(shown["data"]["outcome"], "recorded", "{set:?}: {shown}");
        let refused = session.ask(
            "trellis_show",
            json!({"schemaVersion":1,"target":"a.js","line":2}),
        );
        assert_eq!(refused["error"]["code"], "invalid_request", "{set:?}");
    }
    crate::mcp_protocol::validate_structured_content(&pairs);
}

/// #1869: only a module path needs the architecture core, so an invalid rules file fails it as
/// it fails Explore, and leaves every other target showable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_shows_plain_targets_with_an_invalid_rules_file() {
    use crate::explore_catalog::Checkout;
    use trellis::mcp::catalog::ToolSet;
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod outside;\n"),
        ("src/outside.rs", "pub fn outside() {}\n"),
        (".trellis/rules.toml", "version = 1\n[layers.\n"),
    ])
    .await;
    let mut session = checkout.session(ToolSet::Preview);
    let mut ask = |name: &str, arguments: Value| session.ask(name, arguments);
    let plain = ask(
        "trellis_show",
        json!({"schemaVersion":1,"target":"src/outside.rs::outside"}),
    );
    assert_eq!(plain["data"]["outcome"], "no_viewer", "{plain}");
    // Neither tool's failure locates the fault, which its closed schema has no field for.
    let failed = [
        (
            "trellis_show",
            json!({"schemaVersion":1,"target":"outside::outside"}),
        ),
        (
            "trellis_search",
            json!({"schemaVersion":1,"query":"outside","app":"srv"}),
        ),
    ]
    .map(|(name, arguments)| {
        let answer = ask(name, arguments);
        assert_eq!(answer["error"]["code"], "invalid_rules", "{name}: {answer}");
        (name, answer)
    });
    matches_both_schemas(&failed);
}

/// Each answer of a `preview` tool satisfies its full and its advertised output schema.
pub(crate) fn matches_both_schemas(answers: &[(&str, Value)]) {
    use trellis::mcp::catalog::{OutputSchemas, ToolSet, advertised};
    let schema = |schemas, name: &str| {
        advertised(schemas, ToolSet::Preview)
            .into_iter()
            .find(|entry| entry["name"] == name)
            .unwrap()["outputSchema"]
            .clone()
    };
    let pairs: Vec<_> = answers
        .iter()
        .map(|(name, answer)| {
            json!({"name":name,"structuredContent":answer,
                "fullSchema":schema(OutputSchemas::Full, name),
                "advertisedSchema":schema(OutputSchemas::Envelope, name)})
        })
        .collect();
    crate::mcp_protocol::validate_structured_content(&pairs);
}

/// #1869: while the head's core is not built, a module path answers `building`, and a target
/// that needs no core is shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_shows_plain_targets_while_the_core_is_building() {
    use crate::explore_catalog::Checkout;
    use trellis::mcp::catalog::ToolSet;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", "mod outside;\n"),
            ("src/outside.rs", "pub fn outside() {}\n"),
        ],
    );
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let runtime = checkout.runtime().await;
    let clock = Arc::downgrade(&runtime);
    // Spends the wait for the owner, but not the answer reserve.
    runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(std::time::Duration::from_secs(4));
    }));
    let clock = runtime.clone();
    let mut session = checkout.hooked(
        ToolSet::Preview,
        trellis::mcp::TransportHooksForTests {
            paused_clock_for_tests: Some(Arc::new(move || clock.mcp_call_clock_now_for_tests())),
            ..Default::default()
        },
    );
    let mut show =
        |target: &str| session.ask("trellis_show", json!({"schemaVersion":1,"target":target}));
    let building = show("outside::outside");
    assert_eq!(building["error"]["code"], "building", "{building}");
    assert_eq!(building["error"]["retryable"], true, "{building}");
    let plain = show("src/outside.rs::outside");
    assert_eq!(plain["data"]["outcome"], "no_viewer", "{plain}");
    matches_both_schemas(&[("trellis_show", building), ("trellis_show", plain)]);
}

/// #1869: a `preview` call that selects a checkout with `workspace` keeps its connection's
/// contract, and its request goes to the selected checkout only.
async fn preview_shows_in(other: bool) {
    use crate::explore_catalog::Checkout;
    use trellis::mcp::catalog::ToolSet;
    let checkout = Checkout::with_files(&[("a.js", "function Owner() {}\n")]).await;
    let launch = &checkout.identity;
    let root = launch.root.parent().unwrap().join("selected");
    std::fs::create_dir_all(&root).unwrap();
    // Selecting a checkout asks Git for its common directory.
    for root in [&launch.root, &root] {
        let git = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(root)
            .status();
        assert!(git.unwrap().success());
    }
    std::fs::write(root.join("b.js"), "function Elsewhere() {}\n").unwrap();
    let selected = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let runtime = {
        let mut registry = checkout.registry.lock().await;
        registry.attach_launch(1585, &selected).unwrap();
        registry.activate(&selected.root_key).unwrap()
    };
    runtime.settled_for_tests(None).await.unwrap();
    let app = trellis::http::ProvisionedBrowser::new(
        checkout.registry.clone(),
        TOKEN.to_owned(),
        "127.0.0.1:7331".parse().unwrap(),
    )
    .unwrap()
    .router();
    let path =
        |identity: &WorkspaceIdentity| format!("/api/checkouts/{}/status", identity.root_key);
    // A status read is what makes a viewer.
    for identity in [launch, &selected] {
        assert_eq!(
            browser(&app, &path(identity)).await["viewRequest"],
            Value::Null
        );
    }
    let (target, shown, untouched) = if other {
        ("b.js", &selected, launch)
    } else {
        ("a.js", launch, &selected)
    };
    let answer = checkout.session(ToolSet::Preview).ask(
        "trellis_show",
        json!({"schemaVersion":1,"target":target,"line":1,"workspace":shown.root}),
    );
    assert_eq!(answer["data"]["outcome"], "recorded", "{answer}");
    let request = browser(&app, &path(shown)).await["viewRequest"].clone();
    assert_eq!(request["path"], target, "{request}");
    assert_eq!(
        browser(&app, &path(untouched)).await["viewRequest"],
        Value::Null
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_shows_targets_with_the_launch_root_as_workspace() {
    preview_shows_in(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_shows_targets_in_another_selected_workspace() {
    preview_shows_in(true).await;
}
