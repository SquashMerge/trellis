#![cfg(feature = "test-support")]
//! Opt-in OTLP span export (#1442), through real `trellis mcp` and daemon processes and an
//! in-process fake collector: off builds nothing and opens no network socket; on delivers MCP
//! and daemon spans with the caller's resource attributes and nothing but fixed labels,
//! codes, counts, sizes and timings; a silent collector neither holds up calls nor exit.
use crate::otlp::{Attr, Collector, SpanRecord};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

/// A distinctive declaration, query, tool name and header token: none may be exported.
const SYMBOL: &str = "zz_secret_symbol_name";
const QUERY: &str = "zz secret query text";
const TOOL: &str = "zz_secret_tool_name";
const TOKEN: &str = "zz-secret-ingest-token";

struct Fixture {
    home: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("checkout");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            format!("pub fn {SYMBOL}() -> u32 {{\n    helper()\n}}\nfn helper() -> u32 {{ 7 }}\n"),
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let root = root.canonicalize().unwrap();
        fs::create_dir_all(home.path().join("reports")).unwrap();
        Self { home, root }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn command(&self, env: &[(&str, &str)]) -> Command {
        let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
        command
            .env("HOME", self.home())
            .env("XDG_CACHE_HOME", self.home().join("cache"))
            .env("XDG_DATA_HOME", self.home().join("data"))
            .env(
                "TRELLIS_TEST_DAEMON_PID_FILE",
                self.home().join("auto-daemon.pid"),
            )
            .env(
                "TRELLIS_TEST_DAEMON_STDERR",
                self.home().join("daemon.stderr"),
            )
            .env(
                "TRELLIS_TEST_TELEMETRY_REPORT_DIR",
                self.home().join("reports"),
            )
            .envs(env.iter().copied());
        command
    }

    fn mcp(&self, env: &[(&str, &str)]) -> Mcp {
        let mut child = self
            .command(env)
            .arg("mcp")
            .arg("--workspace")
            .arg(&self.root)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(
                fs::File::create(self.home().join("mcp.stderr")).unwrap(),
            ))
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).unwrap_or(0) != 0 {
                if tx.send(serde_json::from_slice(&line).unwrap()).is_err() {
                    return;
                }
                line.clear();
            }
        });
        let mut mcp = Mcp {
            stdin: child.stdin.take(),
            child,
            lines,
            next: 0,
        };
        let init = mcp.ask(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"telemetry","version":"1"}}),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25", "{init}");
        mcp.notify("notifications/initialized");
        mcp
    }

    /// Each process's report: whether it built an exporter, and its network sockets.
    fn report(&self, process: &str) -> Value {
        let dir = self.home().join("reports");
        let mut found = None;
        trellis::testing::wait_until(&format!("{process} telemetry report"), || {
            found = fs::read_dir(&dir).unwrap().flatten().find_map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                name.starts_with(&format!("{process}-"))
                    .then(|| fs::read(entry.path()).ok())
                    .flatten()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            });
            found.is_some()
        });
        found.unwrap()
    }

    /// Stop the auto-started daemon the way a user does, so it exits through its own
    /// shutdown (and writes its report).
    fn stop_daemon(&self) {
        let _ = self
            .command(&[])
            .args(["daemon", "stop"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop_daemon();
    }
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    next: u64,
}

impl Mcp {
    fn notify(&mut self, method: &str) {
        writeln!(
            self.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":method})
        )
        .unwrap();
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(
            self.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params})
        )
        .unwrap();
        let reply = self
            .lines
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .expect("an MCP reply");
        assert_eq!(reply["id"], self.next, "{reply}");
        reply
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.ask("tools/call", json!({"name":name,"arguments":arguments}))
    }

    /// Ask until the launch checkout's index is ready.
    fn wait_ready(&mut self) {
        let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let reply = self.call("trellis_explore", orient());
            if reply["result"]["structuredContent"]["data"].is_object() {
                return;
            }
            assert!(Instant::now() < deadline, "index never ready: {reply}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Close stdin and wait, no longer than HANG_BACKSTOP, for the process to exit.
    fn finish(mut self) {
        self.stdin.take();
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "trellis mcp exited {status}");
                return;
            }
            assert!(
                started.elapsed() < trellis::testing::HANG_BACKSTOP,
                "trellis mcp did not exit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A cheap read of the whole checkout.
fn orient() -> Value {
    json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["declaration"]})
}

/// Exercise the tools whose arguments carry a symbol name, a query, a path and an unknown
/// tool name, once the index is ready.
fn exercise(mcp: &mut Mcp) {
    mcp.wait_ready();
    let found = mcp.call("trellis_search", json!({"schemaVersion":1,"query":SYMBOL}));
    assert!(found["result"]["structuredContent"].is_object(), "{found}");
    mcp.call(
        "trellis_search",
        json!({"schemaVersion":1,"query":QUERY,"match":"meaning"}),
    );
    mcp.call(
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["source"]}),
    );
    // An Architecture read waits for the head's core, so the daemon builds it.
    mcp.call(
        "trellis_explore",
        json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["endpoints"]}),
    );
    let unknown = mcp.call(TOOL, json!({"schemaVersion":1}));
    assert!(unknown.get("result").or(unknown.get("error")).is_some());
}

#[test]
fn telemetry_off_builds_no_exporter_and_opens_no_network_socket() {
    let fixture = Fixture::new();
    // Headers and resource attributes alone are not an opt-in: only an endpoint is.
    let env = [
        ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Bearer zz"),
        ("OTEL_RESOURCE_ATTRIBUTES", "benchmark.task=off"),
    ];
    let mut mcp = fixture.mcp(&env);
    exercise(&mut mcp);
    mcp.finish();
    assert_eq!(
        fixture.report("mcp"),
        json!({"exporter": false, "inetSockets": 0})
    );
    fixture.stop_daemon();
    assert_eq!(
        fixture.report("daemon"),
        json!({"exporter": false, "inetSockets": 0})
    );
}

#[test]
fn a_failed_exporter_construction_leaves_telemetry_off_without_a_panic() {
    let fixture = Fixture::new();
    // A set endpoint and valid numbers pass Trellis's own checks, so the HTTP client is
    // built; the OTLP builder then refuses the endpoint, which is no URI, and drops it.
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "-*/*-/*-//-/-/invalid-uri"),
        ("RUST_LOG", "trellis=info,opentelemetry=warn"),
    ];
    let mut mcp = fixture.mcp(&env);
    exercise(&mut mcp);
    mcp.finish();
    fixture.stop_daemon();
    // Both processes ran normally with telemetry off, warned, and never panicked.
    for (process, stderr) in [("mcp", "mcp.stderr"), ("daemon", "daemon.stderr")] {
        assert_eq!(
            fixture.report(process),
            json!({"exporter": false, "inetSockets": 0}),
            "{process}"
        );
        let log = fs::read_to_string(fixture.home().join(stderr)).unwrap();
        assert!(
            log.contains("telemetry: exporter not started"),
            "{process}: {log}"
        );
        assert!(!log.contains("panicked"), "{process}: {log}");
    }
}

fn label_like(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 64
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_./-".contains(&byte))
}

/// Fixed labels, codes, counts, sizes and timings only: no export body holds any of
/// `forbidden`, every span name and string attribute is a short label, attribute keys are
/// Trellis's or OpenTelemetry's, and the resource holds only the service, SDK and process
/// attributes plus the caller's own.
fn assert_content_policy(collector: &Collector, forbidden: &[&str], caller_keys: &[&str]) {
    for export in collector.exports() {
        for needle in forbidden {
            assert!(
                !export
                    .body
                    .windows(needle.len())
                    .any(|window| window == needle.as_bytes()),
                "an export carries {needle:?}"
            );
        }
    }
    for span in collector.spans() {
        assert!(
            span.name
                .split(' ')
                .all(|part| label_like(part) && part.len() <= 40)
                && span.name.split(' ').count() <= 2,
            "span name {:?}",
            span.name
        );
        for (key, value) in &span.attributes {
            assert!(
                ["trellis.", "mcp.", "gen_ai."]
                    .iter()
                    .any(|prefix| key.starts_with(prefix))
                    || key == "error.type",
                "attribute key {key:?} on {}",
                span.name
            );
            match value {
                Attr::Str(text) => assert!(label_like(text), "{key} = {text:?}"),
                Attr::Int(_) | Attr::Bool(_) => {}
                Attr::Other => panic!("{key} is not a string, integer or flag"),
            }
        }
        assert!(
            span.status_message.is_empty()
                || trellis::telemetry::outcome_code(&span.status_message) == span.status_message,
            "status message {:?}",
            span.status_message
        );
        for (key, value) in &span.resource {
            if caller_keys.contains(&key.as_str()) {
                continue;
            }
            assert!(
                [
                    "service.name",
                    "service.version",
                    "trellis.process",
                    "telemetry.sdk.name",
                    "telemetry.sdk.language",
                    "telemetry.sdk.version",
                ]
                .contains(&key.as_str()),
                "resource attribute {key:?}"
            );
            assert!(value.str().is_some_and(label_like), "{key} = {value:?}");
        }
    }
}

fn find<'a>(spans: &'a [SpanRecord], name: &str, process: &str) -> Option<&'a SpanRecord> {
    spans
        .iter()
        .find(|span| span.name == name && span.process() == Some(process))
}

#[test]
fn telemetry_exports_labelled_spans_with_the_callers_resource_attributes() {
    let fixture = Fixture::new();
    let collector = Collector::start();
    let headers = format!("authorization=Bearer {TOKEN}");
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.endpoint.as_str()),
        ("OTEL_EXPORTER_OTLP_HEADERS", headers.as_str()),
        (
            "OTEL_RESOURCE_ATTRIBUTES",
            "benchmark.task=t17,benchmark.arm=trellis,benchmark.repetition=3",
        ),
        // An agent's own service name never relabels Trellis's spans.
        ("OTEL_SERVICE_NAME", "agent-under-test"),
        ("OTEL_BSP_SCHEDULE_DELAY", "50"),
    ];
    let mut mcp = fixture.mcp(&env);
    exercise(&mut mcp);
    mcp.finish();
    // Shutdown flushed and dropped the exporter's client off the runtime, without a panic.
    let log = fs::read_to_string(fixture.home().join("mcp.stderr")).unwrap();
    assert!(!log.contains("panicked"), "{log}");
    // The relay flushed at exit; the daemon exports on its schedule.
    let spans = collector.wait_for("MCP, index and Architecture spans", |spans| {
        find(spans, "tools/call trellis_search", "mcp").is_some()
            && find(spans, "tools/call unknown", "mcp").is_some()
            && find(spans, "trellis.index", "daemon").is_some()
            && find(spans, "trellis.architecture.build", "daemon").is_some()
    });

    let exports = collector.exports();
    let export = &exports[0];
    assert_eq!(export.path, "/v1/traces");
    assert_eq!(
        export.headers.get("content-type").map(String::as_str),
        Some("application/x-protobuf")
    );
    assert_eq!(
        export.headers.get("authorization"),
        Some(&format!("Bearer {TOKEN}"))
    );

    for span in &spans {
        let resource = |key: &str| span.resource.get(key).and_then(Attr::str);
        assert_eq!(resource("service.name"), Some("trellis"), "{span:?}");
        assert_eq!(resource("service.version"), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(resource("benchmark.task"), Some("t17"));
        assert_eq!(resource("benchmark.arm"), Some("trellis"));
        assert_eq!(resource("benchmark.repetition"), Some("3"));
        assert!(span.end >= span.start, "{span:?}");
    }

    let find_call = find(&spans, "tools/call trellis_search", "mcp").unwrap();
    assert_eq!(find_call.kind, 2, "a server span");
    assert_eq!(find_call.label("mcp.method.name"), Some("tools/call"));
    assert_eq!(find_call.label("gen_ai.tool.name"), Some("trellis_search"));
    assert_eq!(find_call.label("trellis.outcome"), Some("ok"));
    assert!(matches!(
        find_call.attr("trellis.mcp.response_bytes"),
        Some(Attr::Int(bytes)) if *bytes > 0
    ));
    assert!(matches!(
        find_call.label("trellis.mcp.freshness"),
        Some("fresh" | "catchingUp" | "possiblyStale" | "stale")
    ));
    assert!(matches!(
        find_call.attr("trellis.mcp.partial"),
        Some(Attr::Bool(_))
    ));
    let unknown = find(&spans, "tools/call unknown", "mcp").unwrap();
    assert_eq!(unknown.label("gen_ai.tool.name"), Some("unknown"));
    assert_ne!(unknown.label("trellis.outcome"), Some("ok"));
    assert_eq!(unknown.status_code, 2, "a failed call is an error span");

    let index = find(&spans, "trellis.index", "daemon").unwrap();
    assert!(index.label("trellis.trigger").is_some(), "{index:?}");
    assert!(index.label("trellis.outcome").is_some(), "{index:?}");
    let architecture = find(&spans, "trellis.architecture.build", "daemon").unwrap();
    assert!(matches!(
        architecture.label("trellis.architecture.path"),
        Some("full" | "incremental")
    ));

    let root = fixture.root.to_str().unwrap();
    let home = fixture.home().to_str().unwrap();
    assert_content_policy(
        &collector,
        &[
            root,
            home,
            "src/lib.rs",
            SYMBOL,
            "helper",
            QUERY,
            TOOL,
            TOKEN,
        ],
        &["benchmark.task", "benchmark.arm", "benchmark.repetition"],
    );
}

#[test]
fn a_silent_collector_drops_spans_rather_than_holding_up_calls_or_exit() {
    let fixture = Fixture::new();
    let collector = Collector::black_hole();
    // Every export waits an hour (the ceiling), far past HANG_BACKSTOP, for an answer that
    // never comes, and the queue holds two spans: once the first export hangs, later spans
    // can only be dropped or block. Time is bounded only by the hang backstop (owner ruling);
    // the hour-long export makes any blocking outlast it.
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.endpoint.as_str()),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "3600000"),
        ("OTEL_BSP_SCHEDULE_DELAY", "10"),
        ("OTEL_BSP_MAX_QUEUE_SIZE", "2"),
        ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "1"),
        ("RUST_LOG", "trellis=info,opentelemetry=warn"),
    ];
    let mut mcp = fixture.mcp(&env);
    mcp.wait_ready();
    trellis::testing::wait_until("an export reached the silent collector", || {
        collector.connections() > 0
    });
    // Each call answers before HANG_BACKSTOP (`ask` waits no longer); a synchronous export
    // would hold it for the hour.
    for _ in 0..20 {
        let reply = mcp.call("trellis_explore", orient());
        assert!(
            reply["result"]["structuredContent"]["error"].is_null(),
            "{reply}"
        );
    }
    // The batch processor reports the first span it drops for a full queue: spans are
    // dropped, not waited on.
    let stderr = fixture.home().join("mcp.stderr");
    trellis::testing::wait_until("a dropped span", || {
        fs::read_to_string(&stderr)
            .is_ok_and(|log| log.contains("BatchSpanProcessor.SpanDroppingStarted"))
    });
    // The process exits before HANG_BACKSTOP (`finish` waits no longer) although its last
    // export is hung for an hour: the shutdown flush is bounded by
    // `telemetry::SHUTDOWN_BOUND` (2 s), not by the export timeout.
    mcp.finish();
}
