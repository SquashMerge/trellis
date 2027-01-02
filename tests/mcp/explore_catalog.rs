#![cfg(feature = "test-support")]
use crate::mcp_protocol::{architecture_built, modern, next_reply, published_inactive_checkout};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use trellis::daemon::registry::CheckoutRegistry;
use trellis::store::topology::TopologyRoots;

pub(super) const RULES: &str = "version = 1\n\
[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n\
[layers.web]\napp = \"web\"\norder = 2\npaths = [\"web/**\"]\n";

pub(super) fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod outside;\npub fn target() {}\npub fn caller() { target(); target(); }\n#[test]\nfn test_caller() { target(); }\n",
        ),
        ("src/outside.rs", "pub fn outside() { crate::target(); }\n"),
        (
            "tests/it.rs",
            "use srv::target;\n#[test]\nfn integration_caller() { target(); }\n",
        ),
        (
            "src/main.rs",
            "async fn health() {}\nfn router() -> Router { Router::new().route(\"/health\", get(health)) }\nfn main() {}\n",
        ),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        (
            "web/app.js",
            "import {util} from './util.js';\nexport async function load() { await fetch('/health'); util(); }\n",
        ),
        ("web/util.js", "export function util() {}\n"),
        (".trellis/rules.toml", RULES),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_startup_failure_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    use trellis::store::topology::WorkspaceIdentity;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("a.js"), "export function a() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let mut session = checkout.session();
    let failed = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}));
    assert_eq!(failed["error"]["code"], "index_not_ready", "{failed}");
    assert_eq!(failed["error"]["retryable"], true);
    assert_eq!(failed["error"]["indexState"], "indexing");
    assert_eq!(
        failed["error"]["progress"],
        json!({"completed":0,"total":null})
    );
    assert_eq!(failed["error"]["currentBasis"], Value::Null);
    assert_eq!(failed["error"]["currentContentHash"], Value::Null);
    assert_eq!(failed["workspace"], json!(checkout.identity.root));
    assert!(failed.get("data").is_none());
    let native = session.explore(json!({"schemaVersion":1,"target":".","kind":"directory",
        "aspects":["source"]}));
    // #2083: every target says how far the first index is.
    assert_eq!(native["error"], failed["error"]);
    let invalid =
        session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace","limit":0}));
    assert!(invalid["error"].get("indexState").is_none());
    assert!(invalid["error"].get("progress").is_none());
    let full = advertised(OutputSchemas::Full)[0]["outputSchema"].clone();
    let envelope = advertised(OutputSchemas::Envelope)[0]["outputSchema"].clone();
    let mut pairs = [failed, native, invalid]
        .into_iter()
        .map(|answer| {
            json!({
        "name":"trellis_explore","structuredContent":answer,"fullSchema":full,
        "advertisedSchema":envelope})
        })
        .collect::<Vec<_>>();
    let show = session.ask(
        "trellis_show",
        json!({"schemaVersion":1,"target":"a.js","kind":"file","line":1}),
    );
    assert_eq!(show["error"], pairs[0]["structuredContent"]["error"]);
    pairs.push(json!({"name":"trellis_show","structuredContent":show,
        "fullSchema":advertised(OutputSchemas::Full)[2]["outputSchema"],
        "advertisedSchema":advertised(OutputSchemas::Envelope)[2]["outputSchema"]}));
    drop(session);
    // A published head without a core is the distinct architecture building case.
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &files());
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let (_reached, _build) = hold_build(&runtime.browser_scheduler().unwrap());
    let clock = runtime.clone();
    runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
        clock.advance_mcp_clock_for_tests(std::time::Duration::from_secs(60));
    }));
    let building = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["declaration","rules"]}));
    assert_eq!(building["error"]["code"], "building", "{building}");
    assert!(building["error"].get("progress").is_some());
    assert!(building["error"].get("retryAfterMs").is_some());
    assert!(building["error"].get("indexState").is_none());
    assert!(building.get("data").is_none());
    // #1783: asked for with others, `structure` is named as what is not ready, with whatever
    // else waits for the core, and the offered rest does answer.
    let clock = Arc::downgrade(&runtime);
    // Spends the wait for the owner, but not the answer reserve.
    runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(std::time::Duration::from_secs(4));
    }));
    let clock = runtime.clone();
    let mut session = checkout.hooked(trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(Arc::new(move || clock.mcp_call_clock_now_for_tests())),
        ..Default::default()
    });
    for (target, kind, aspects, waiting, ready) in [
        (
            ".",
            "workspace",
            json!(["declaration", "structure"]),
            "structure",
            Some("declaration"),
        ),
        (
            ".",
            "workspace",
            json!(["rules", "structure", "metrics"]),
            "rules, structure",
            Some("metrics"),
        ),
        (
            "src",
            "directory",
            json!(["structure", "metrics", "source"]),
            "structure",
            Some("metrics"),
        ),
        (
            "src",
            "directory",
            json!(["declaration", "structure"]),
            // Whether an earlier core has the `structure` isn't known (#1953).
            "declaration",
            None,
        ),
        ("src", "directory", json!(["structure"]), "", None),
        // Only aspects that apply are named: `structure` applies to neither of these.
        (
            "src/lib.rs",
            "file",
            json!(["source", "references", "structure"]),
            "references",
            Some("source"),
        ),
        (
            "src/lib.rs::caller",
            "symbol",
            json!(["callers", "endpoints", "structure"]),
            "endpoints",
            Some("callers"),
        ),
        // #2172: so do a declaration's `references`, which are its `callers`.
        (
            "src/lib.rs::caller",
            "symbol",
            json!(["references", "endpoints", "structure"]),
            "endpoints",
            Some("references"),
        ),
        // A Rust module path is itself resolved from the core.
        (
            "crate::caller",
            "symbol",
            json!(["references", "structure"]),
            "references",
            None,
        ),
        // An app is itself resolved from the core.
        (
            "web/package.json",
            "app",
            json!(["metrics", "structure"]),
            "metrics, structure",
            None,
        ),
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
            "aspects":aspects}));
        assert_eq!(answer["error"]["code"], "building", "{answer}");
        assert_eq!(answer["error"]["retryable"], true, "{answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        let named = match (waiting, ready) {
            ("", _) => "retry shortly".to_owned(),
            (_, None) => format!("retry shortly. Not ready: {waiting}"),
            (_, Some(ready)) => {
                format!("retry shortly. Not ready: {waiting}; {ready} can be asked for now")
            }
        };
        assert!(message.ends_with(&named), "{message}");
        if let Some(ready) = ready {
            success(
                &session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
                "aspects":[ready]})),
            );
        }
    }
    // Without a kind, finding the target waits, so no aspect is named, only the kind that
    // avoids the wait for a declaration (#1939).
    let answer = session.explore(json!({"schemaVersion":1,"target":"src",
        "aspects":["metrics","structure"]}));
    assert_eq!(answer["error"]["code"], "building", "{answer}");
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(
        message.ends_with(
            "retry shortly. If the target is a declaration, kind \"symbol\" avoids this wait"
        ),
        "{message}"
    );
    drop(session);
    let mut progressed = building.clone();
    progressed["error"]["progress"] = json!({"phase":"reading","completed":1,"total":2});
    pairs.push(
        json!({"name":"trellis_explore","structuredContent":progressed,
        "fullSchema":full,"advertisedSchema":envelope}),
    );
    pairs.push(
        json!({"name":"trellis_explore","structuredContent":building,
        "fullSchema":full,"advertisedSchema":envelope}),
    );
    crate::mcp_protocol::validate_structured_content(&pairs);
}

/// Holds every following build before its core is published, until the sender is dropped.
pub(super) fn hold_build(
    scheduler: &trellis::http::DaemonState,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    use std::sync::{Mutex, mpsc};
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| {
        if point == "architecture_apps" {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    (reached, release)
}

pub(super) struct Checkout {
    _temp: tempfile::TempDir,
    pub identity: trellis::store::topology::WorkspaceIdentity,
    pub registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
}

impl Checkout {
    pub async fn new() -> Self {
        Self::with_files(&files()).await
    }

    pub async fn with_files(files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(temp.path(), files);
        Self::published(temp, identity, topology).await
    }

    pub async fn published(
        temp: tempfile::TempDir,
        identity: trellis::store::topology::WorkspaceIdentity,
        topology: TopologyRoots,
    ) -> Self {
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(1584, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        let registry = Arc::new(tokio::sync::Mutex::new(registry));
        architecture_built(&registry, &identity).await;
        runtime.settled_for_tests(None).await.unwrap();
        Self {
            _temp: temp,
            identity,
            registry,
        }
    }

    /// Serve an already published pin while startup reconciliation is held, as in the
    /// hard-trace replay. Dropping the sender releases startup even on assertion failure.
    pub(super) async fn pinned(
        temp: tempfile::TempDir,
        identity: trellis::store::topology::WorkspaceIdentity,
        topology: TopologyRoots,
        pin: trellis::model::IndexPin,
    ) -> (Self, std::sync::mpsc::Sender<()>) {
        let (checkout, release) = Self::held(temp, identity, topology).await;
        let runtime = checkout
            .registry
            .lock()
            .await
            .runtime(&checkout.identity.root_key)
            .unwrap();
        let scheduler = runtime.browser_scheduler().unwrap();
        scheduler.architecture_hint();
        tokio::task::spawn_blocking(move || {
            scheduler.await_architecture_idle_for_tests();
            assert!(scheduler.architecture_core_for_tests(pin).is_some());
        })
        .await
        .unwrap();
        (checkout, release)
    }

    /// A deterministic admission window before startup reconciliation and watcher work.
    pub(super) async fn held(
        temp: tempfile::TempDir,
        identity: trellis::store::topology::WorkspaceIdentity,
        topology: TopologyRoots,
    ) -> (Self, std::sync::mpsc::Sender<()>) {
        use std::sync::{Mutex, mpsc};
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(1584, &identity).unwrap();
        let (release, held) = mpsc::channel();
        let (entered, startup) = mpsc::channel();
        let held = Mutex::new(held);
        registry.set_next_startup_hook_for_tests(Arc::new(move || {
            entered.send(()).unwrap();
            let _ = held.lock().unwrap().recv();
        }));
        registry.activate(&identity.root_key).unwrap();
        startup
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        (
            Self {
                _temp: temp,
                identity,
                registry: Arc::new(tokio::sync::Mutex::new(registry)),
            },
            release,
        )
    }

    /// Have the owner build the core of the current head and rules files, and wait for it. A
    /// test's watcher has no OS delivery, so nothing else need build the core of a rules file the test
    /// changed before a read asks for it.
    pub async fn built(&self) {
        architecture_built(&self.registry, &self.identity).await;
    }

    pub async fn runtime(&self) -> Arc<trellis::daemon::registry::CheckoutRuntime> {
        let registry = self.registry.lock().await;
        registry.runtime(&self.identity.root_key).unwrap()
    }

    /// The whole architecture answer that Explore's sections page: `references`, `check` or
    /// `explain`.
    pub async fn whole(&self, kind: &str, arguments: Value) -> Value {
        let evidence = match kind {
            "check" => Some(1),
            "explain" => Some(arguments["limit"].as_u64().unwrap_or(5) as usize),
            _ => None,
        };
        let mut answer = self
            .runtime()
            .await
            .architecture_answer_for_tests(kind, arguments)
            .unwrap();
        // A check row keeps one evidence entry (#725), an explained one as many as `limit`.
        if let Some(entries) = evidence {
            trellis::mcp::architecture::sample_evidence(&mut answer, entries);
        }
        // A check lists what deviates first, then what is unknown (#714).
        if kind == "check" {
            for field in ["instances", "testOnly"] {
                answer[field].as_array_mut().unwrap().sort_by_key(|row| {
                    match row["status"].as_str() {
                        Some("deviates") => 0,
                        Some("unknown") => 1,
                        Some("conforms") => 2,
                        _ => 3,
                    }
                });
            }
        }
        answer
    }

    pub fn session(&self) -> Session {
        self.hooked(Default::default())
    }

    /// A session whose relay runs with `--text-results` (#1852).
    pub fn text_session(&self) -> Session {
        self.open(true, Default::default())
    }

    /// A session whose calls run on a paused clock, for a test of what an answer holds, not
    /// of how fast it comes: a busy host cannot pass the call's deadline (#197).
    ///
    /// This freezes the clock of the checkout's shared runtime for good. Calling this again
    /// resets it. Don't use it to test a real deadline or budget, or beside a session on the
    /// real clock of the same checkout.
    pub async fn paused_session(&self) -> Session {
        let hooks = crate::mcp_protocol::paused_clock_hooks(&self.runtime().await);
        self.hooked(hooks)
    }

    pub fn hooked(&self, hooks: trellis::mcp::TransportHooksForTests) -> Session {
        self.open(false, hooks)
    }

    fn open(&self, text_results: bool, hooks: trellis::mcp::TransportHooksForTests) -> Session {
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
            .unwrap();
        let workspace = trellis::mcp::OpenedWorkspace::new(
            trellis::store::topology::WorkspaceIdentity::discover(
                Some(&self.identity.root),
                &self.identity.root,
            )
            .unwrap()
            .attach_marker()
            .unwrap(),
        )
        .with_text_results(text_results)
        .with_transport_hooks_for_tests(hooks)
        .with_call_workers_for_tests(Default::default());
        let registry = self.registry.clone();
        let handle = tokio::runtime::Handle::current();
        let thread = std::thread::spawn(move || {
            trellis::mcp::run_socket(workspace, server, registry, 1584, handle)
        });
        Session {
            reader: Some(BufReader::new(client.try_clone().unwrap())),
            client: Some(client),
            thread: Some(thread),
            next: 0,
        }
    }
}

pub(super) struct Session {
    client: Option<UnixStream>,
    reader: Option<BufReader<UnixStream>>,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    next: u64,
}
impl Session {
    pub fn request(&mut self, method: &str, fields: Value) -> Value {
        self.send(method, fields);
        self.reply()
    }
    /// Sends one request without waiting, for a test that acts while the call runs.
    pub fn send(&mut self, method: &str, fields: Value) -> u64 {
        self.next += 1;
        writeln!(
            self.client.as_mut().unwrap(),
            "{}",
            modern(json!(self.next), method, fields)
        )
        .unwrap();
        self.next
    }
    pub fn reply(&mut self) -> Value {
        next_reply(self.reader.as_mut().unwrap())
    }
    pub fn cancel(&mut self, id: u64) {
        let params = json!({"requestId":id});
        let cancelled = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":params});
        writeln!(self.client.as_mut().unwrap(), "{cancelled}").unwrap();
    }
    pub fn ask(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["structuredContent"].clone()
    }
    pub fn explore(&mut self, arguments: Value) -> Value {
        self.ask("trellis_explore", arguments)
    }
    /// An Explore answer to a request whose ID, which the answer repeats, is `length` long.
    pub fn explore_with_id(&mut self, length: usize, arguments: Value) -> Value {
        let call = json!({"name":"trellis_explore","arguments":arguments});
        let request = modern(json!("i".repeat(length)), "tools/call", call);
        writeln!(self.client.as_mut().unwrap(), "{request}").unwrap();
        let reply = self.reply();
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["structuredContent"].clone()
    }
    /// An Explore answer, with the bytes of its whole `tools/call` reply line as written,
    /// trailing LF included (#1699).
    pub fn explore_wire(&mut self, arguments: Value) -> (Value, usize) {
        self.next += 1;
        writeln!(
            self.client.as_mut().unwrap(),
            "{}",
            modern(
                json!(self.next),
                "tools/call",
                json!({"name":"trellis_explore","arguments":arguments})
            )
        )
        .unwrap();
        let mut line = String::new();
        self.reader.as_mut().unwrap().read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        (reply["result"]["structuredContent"].clone(), line.len())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            let _ = client.shutdown(std::net::Shutdown::Both);
        }
        self.reader.take();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap().unwrap();
        }
    }
}

/// A section's tagged rows; a compact page's shared type is written back on each (#1852).
pub(super) fn typed_rows(section: &Value) -> Vec<Value> {
    let mut rows = section["rows"].as_array().unwrap().clone();
    for row in &mut rows {
        if row.get("type").is_none() {
            row["type"] = section["meta"]["defaults"]["type"].clone();
        }
        assert!(row["type"].is_string(), "{section}");
    }
    rows
}

/// A section's rows, untagged, of one row type.
pub(super) fn rows(section: &Value, tag: &str) -> Vec<Value> {
    typed_rows(section)
        .into_iter()
        .filter(|row| row["type"] == tag)
        .map(|mut row| row["row"].take())
        .collect()
}

/// The completeness of an Explore callers or callees section, in either detail mode.
pub(super) fn completeness(section: &Value) -> &Value {
    let meta = &section["meta"];
    ["incoming", "outgoing"]
        .iter()
        .map(|direction| &meta["native"][*direction]["completeness"])
        .chain([&meta["completeness"]])
        .find(|summary| summary.is_object())
        .unwrap_or(&Value::Null)
}

/// #1972: why a call list isn't `complete`, in either detail mode. For a `complete` one, a full
/// section has an empty list and a compact one leaves it out.
pub(super) fn reasons(section: &Value) -> Vec<&str> {
    let summary = completeness(section);
    let complete = summary["status"] == "complete";
    let full = section["meta"]["native"].is_object();
    assert_eq!(
        summary.get("reasons").is_none(),
        complete && !full,
        "{section}"
    );
    assert_eq!(
        summary["reasons"] == json!([]),
        complete && full,
        "{section}"
    );
    summary["reasons"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|reason| reason.as_str().unwrap())
        .collect()
}

/// The warning codes of an envelope or of a section's labels, in either detail mode.
pub(super) fn codes(labels: &Value) -> Vec<&str> {
    labels["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|warning| warning["code"].as_str().unwrap())
        .collect()
}

/// A compact section's tagged rows with its `meta.defaults` written back, by the rules of
/// #1852's amendment alone: first the fields each row type shares, then `sourceSetId` and
/// `language` on every key. A quiet value the page left out is written too. The page names no
/// source set when it has only one, so that field stays absent then.
pub(super) fn expanded_rows(section: &Value) -> Vec<Value> {
    let defaults = &section["meta"]["defaults"];
    let mut rows = typed_rows(section);
    for row in &mut rows {
        let tag = row["type"].as_str().unwrap().to_owned();
        let positions: &[(&str, &[&str])] = match tag.as_str() {
            "incoming_call" => &[(
                "/row",
                &[
                    "callerRole",
                    "calleeText",
                    "bindingMatch",
                    "disposition",
                    "boundaryReason",
                    "evidenceTier",
                    "freshness",
                ],
            )],
            "use" => &[(
                "/row",
                &["callerRole", "bindingMatch", "evidenceTier", "freshness"],
            )],
            "outgoing_call" => &[(
                "/row",
                &["path", "boundaryReason", "evidenceTier", "freshness"],
            )],
            "declaration" => &[
                ("/row", &["path"]),
                ("/row/value", &["evidenceTier", "freshness"]),
                ("/row/value/declaration", &["kind", "role"]),
            ],
            "reference_production" | "reference_test" | "observed_user" => &[(
                "/row/value",
                &["evidenceTier", "freshness", "source", "target"],
            )],
            "reference_unresolved" => &[("/row/value", &["freshness", "source"])],
            "membership" => &[("/row", &["app", "layer", "freshness"])],
            "metric" => &[("/row", &["path", "kind", "role"])],
            "reference_group" => &[("/row", &["view"])],
            "source_line" => &[("/row", &["evidenceTier"])],
            "rule_instance" | "rule_test_only" => &[(
                "/row",
                &[
                    "rule",
                    "status",
                    "sourceLayer",
                    "destinationLayer",
                    "target",
                ],
            )],
            _ => &[],
        };
        // These rows share no freshness: only a page without that default leaves out a quiet one.
        if ["source_line", "rule_instance", "rule_test_only"].contains(&tag.as_str())
            && defaults.get("freshness").is_none()
            && row["row"].get("freshness").is_none()
        {
            row["row"]["freshness"] = json!("fresh");
        }
        for (at, fields) in positions {
            let object = row.pointer_mut(at).unwrap().as_object_mut().unwrap();
            for field in *fields {
                let quiet = match *field {
                    "freshness" => json!("fresh"),
                    "boundaryReason" => json!("none"),
                    "disposition" => json!("resolved"),
                    _ => Value::Null,
                };
                let value = defaults.get(*field).unwrap_or(&quiet);
                if !object.contains_key(*field) && !value.is_null() {
                    object.insert((*field).to_owned(), value.clone());
                }
            }
        }
        // Each path names its entry in the page's list of verdicts (#1852).
        if tag == "governance" {
            let verdicts = &section["meta"]["rules"]["governance"]["verdicts"];
            for path in row["row"]["paths"].as_array_mut().unwrap() {
                if let Some(index) = path.get("references").and_then(Value::as_u64) {
                    path["references"] = verdicts[index as usize].clone();
                }
            }
        }
        if !["references", "language", "workspace_status", "app"].contains(&tag.as_str()) {
            let package = tag.ends_with("external_package");
            restore_keys(&mut row["row"], defaults, package);
        }
    }
    rows
}

/// A key is an object with a `path`, a `package` or a `callerLookupKey`, outside a `nextCall`.
/// A package's evidence is a manifest, which has no language.
fn restore_keys(value: &mut Value, defaults: &Value, package: bool) {
    if let Some(items) = value.as_array_mut() {
        for item in items {
            restore_keys(item, defaults, package);
        }
        return;
    }
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    let key = ["path", "package", "callerLookupKey"]
        .iter()
        .any(|name| fields.get(*name).is_some_and(Value::is_string));
    for (name, value) in fields.iter_mut() {
        if name == "evidence" && package {
            let mut defaults = defaults.clone();
            if let Some(defaults) = defaults.as_object_mut() {
                defaults.remove("language");
            }
            restore_keys(value, &defaults, package);
        } else if name != "nextCall" {
            restore_keys(value, defaults, package);
        }
    }
    for field in ["sourceSetId", "language"] {
        if let Some(value) = defaults
            .get(field)
            .filter(|_| key && !fields.contains_key(field))
        {
            fields.insert(field.to_owned(), value.clone());
        }
    }
}

pub(super) fn section<'a>(answer: &'a Value, aspect: &str) -> &'a Value {
    assert!(answer.get("error").is_none(), "{answer}");
    answer["data"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["aspect"] == aspect)
        .unwrap_or_else(|| panic!("missing {aspect}: {answer}"))
}

pub(super) fn success(answer: &Value) {
    assert!(answer.get("error").is_none(), "{answer}");
    assert!(answer.get("basis").is_some(), "{answer}");
    assert!(answer.get("evidenceBasis").is_none(), "{answer}");
}

/// A session lists Explore first and accepts none of the tools it replaced (#1903).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_lists_explore_and_accepts_no_replaced_tool() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let checkout = Checkout::new().await;
    let mut explore = checkout.session();
    let listed = explore.request("tools/list", json!({}));
    assert_eq!(
        listed["result"]["tools"],
        json!(advertised(OutputSchemas::Envelope))
    );
    assert_eq!(listed["result"]["tools"][0]["name"], "trellis_explore");
    let detail_schema = json!({"enum":["compact","full"],"default":"compact"});
    for schemas in [OutputSchemas::Envelope, OutputSchemas::Full] {
        assert_eq!(
            advertised(schemas)[0]["inputSchema"]["properties"]["detail"],
            detail_schema
        );
    }
    for name in ["trellis_incoming_calls", "trellis_workspace_describe"] {
        let refused = explore.request(
            "tools/call",
            json!({"name":name,"arguments":{"schemaVersion":1}}),
        );
        assert_eq!(refused["error"]["code"], -32602, "{refused}");
    }
}

/// After discovery, one call answers "who calls `target`?": the callers are in the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_one_call_answers_a_callers_question() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let listed = session.request("tools/list", json!({}));
    assert_eq!(listed["result"]["tools"][0]["name"], "trellis_explore");
    let reply = session.request(
        "tools/call",
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"target"}}),
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let answer = &reply["result"]["structuredContent"];
    success(answer);
    assert_eq!(
        answer["data"]["resolved"]["lookupKey"],
        "src/lib.rs::target"
    );
    let callers = section(answer, "callers");
    let mut names: Vec<_> = rows(callers, "incoming_call")
        .iter()
        .map(|row| row["callerLookupKey"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "src/lib.rs::caller",
            "src/lib.rs::caller",
            "src/lib.rs::test_caller",
            "src/outside.rs::outside",
            "tests/it.rs::integration_caller",
        ]
    );
    assert_eq!(
        crate::list_status::section_cursor(callers),
        json!({"offset":0,"nextOffset":null,"total":5})
    );
    // Production and test callers keep their roles; the most common one is the section's
    // default (#1672).
    let roles: std::collections::BTreeSet<_> = rows(callers, "incoming_call")
        .iter()
        .map(|row| {
            row.get("callerRole")
                .unwrap_or(&callers["meta"]["defaults"]["callerRole"])
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(roles, ["production".to_owned(), "test".to_owned()].into());
}

/// Real explore answers validate against both advertised schemas: the full one
/// (`--full-output-schemas`) and the default envelope. That includes failures before
/// admission and after it, whose `currentBasis` and `currentContentHash` may be null.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_answers_and_failures_validate_against_both_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let full = advertised(OutputSchemas::Full)[0]["outputSchema"].clone();
    let envelope = advertised(OutputSchemas::Envelope)[0]["outputSchema"].clone();
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let mut pairs = Vec::new();
    for (arguments, code) in [
        // Rejected before admission.
        (
            json!({"schemaVersion":1,"target":""}),
            Some("invalid_request"),
        ),
        (
            json!({"schemaVersion":1,"target":"target","offset":0}),
            Some("invalid_request"),
        ),
        // Failed after admission.
        (
            json!({"schemaVersion":1,"target":"targte","kind":"symbol"}),
            Some("not_found"),
        ),
        // #1705: a rule name under another kind, the rules file, and a rule-name miss.
        (
            json!({"schemaVersion":1,"target":"$layers","kind":"layer"}),
            Some("unsupported_target"),
        ),
        (
            json!({"schemaVersion":1,"target":".trellis/rules.toml"}),
            Some("unsupported_target"),
        ),
        (
            json!({"schemaVersion":1,"target":"$layer","kind":"rule"}),
            Some("not_found"),
        ),
        (
            json!({"schemaVersion":1,"target":"src/"}),
            Some("unsupported_target"),
        ),
        (
            json!({"schemaVersion":1,"target":"target","aspects":["callers"],"offset":99}),
            Some("range_too_large"),
        ),
        (
            json!({"schemaVersion":1,"target":"target","expectedBasis":
            {"indexGeneration":"00000000-0000-4000-8000-000000000001","indexRevision":1}}),
            Some("revision_conflict"),
        ),
        // Answers.
        (json!({"schemaVersion":1,"target":"web","limit":1}), None),
        (
            json!({"schemaVersion":1,"target":"src/lib.rs::target"}),
            None,
        ),
        (
            json!({"schemaVersion":1,"target":"srv","aspects":["rules","references"]}),
            None,
        ),
        (json!({"schemaVersion":1,"target":"$layers"}), None),
    ] {
        let mut full_arguments = arguments.clone();
        full_arguments["detail"] = json!("full");
        let compact = session.explore(arguments.clone());
        let mut detailed = session.explore(full_arguments);
        if let Some(code) = code {
            assert_eq!(compact["error"]["code"], code, "{arguments}: {compact}");
            assert!(compact.get("data").is_none());
            detailed["requestId"] = compact["requestId"].clone();
            assert_eq!(detailed, compact, "{arguments}");
        } else {
            success(&compact);
            success(&detailed);
        }
        for answer in [compact, detailed] {
            pairs.push(json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":full,"advertisedSchema":envelope}));
        }
    }
    for detail in [Value::Null, json!(true), json!("FULL"), json!("")] {
        let answer = session.explore(json!({"schemaVersion":1,"target":"target","detail":detail}));
        assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
        assert_eq!(
            answer["error"]["message"],
            "`detail` must be \"compact\" or \"full\""
        );
        assert!(answer.get("data").is_none(), "{answer}");
    }
    // Both null and present basis fields occur among these failures.
    let bases: Vec<_> = pairs[..18]
        .iter()
        .map(|pair| pair["structuredContent"]["error"]["currentBasis"].is_null())
        .collect();
    assert!(bases.contains(&true) && bases.contains(&false), "{bases:?}");
    crate::mcp_protocol::validate_structured_content(&pairs);
}
