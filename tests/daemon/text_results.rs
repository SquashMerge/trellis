#![cfg(feature = "test-support")]
//! `trellis mcp --text-results` (#1825) carries the same data as the default form, through the
//! real relay and one shared daemon.
use crate::daemon_mcp::{data_under, stop_fixture_daemon};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use trellis::{
    daemon::{SocketOwner, SocketPaths},
    mcp::wire::RESPONSE_BYTES,
};

pub(crate) struct Peer {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Vec<u8>>,
    modern: bool,
}

impl Peer {
    pub(crate) fn start(home: &Path, root: &Path, args: &[&str], modern: bool) -> Self {
        let mut child = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")))
            .args(["mcp", "--workspace"])
            .arg(root)
            .args(args)
            .env("HOME", home)
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("auto-daemon.pid"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).split(b'\n') {
                if tx.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        let mut peer = Self {
            stdin: child.stdin.take().unwrap(),
            child,
            lines,
            modern,
        };
        if !modern {
            peer.ask(
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},
                    "clientInfo":{"name":"test","version":"1"}}),
            );
            writeln!(
                peer.stdin,
                r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
            )
            .unwrap();
        }
        peer
    }
    /// The raw reply line, without its LF. Every request here has one ID, so lines compare.
    fn ask(&mut self, method: &str, params: Value) -> Vec<u8> {
        self.ask_as(7, method, params)
    }
    pub(crate) fn ask_as(&mut self, id: u64, method: &str, mut params: Value) -> Vec<u8> {
        if self.modern {
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}});
        }
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        self.lines
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap()
    }
    fn call(&mut self, name: &str, arguments: &Value) -> Vec<u8> {
        self.ask("tools/call", json!({"name":name,"arguments":arguments}))
    }
    /// A call's answer once the checkout has settled.
    fn settled(&mut self, name: &str, arguments: &Value) -> Vec<u8> {
        let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let line = self.call(name, arguments);
            let reply: Value = serde_json::from_slice(&line).unwrap();
            let result = &reply["result"];
            let envelope = match result.get("structuredContent") {
                Some(envelope) => envelope.clone(),
                None => {
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
                }
            };
            if envelope["error"]["retryable"] != true && envelope["catchingUp"] != true {
                return line;
            }
            assert!(Instant::now() < deadline, "never settled: {reply}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The client goes first, then the daemon it started.
pub(crate) struct Cleanup<'a>(pub(crate) &'a Path);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        stop_fixture_daemon(self.0);
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Owns the fixture daemon's socket and hangs up on every connection, so that no daemon can
/// answer or start until this is dropped.
struct NoDaemon {
    socket: PathBuf,
    done: Arc<AtomicBool>,
    hanging_up: Option<JoinHandle<()>>,
    _owner: SocketOwner,
}
impl NoDaemon {
    fn replace(home: &Path) -> Self {
        let paths = SocketPaths::new(&data_under(home).unwrap());
        let mut owner = None;
        // A stopped daemon can hold its lock for a moment, and one that lost the election to it
        // can still take over.
        trellis::testing::wait_until("the daemon's lock", || {
            stop_fixture_daemon(home);
            owner = SocketOwner::acquire(&paths).unwrap();
            owner.is_some()
        });
        let owner = owner.unwrap();
        let listener = owner.listener().try_clone().unwrap();
        listener.set_nonblocking(true).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        let hanging_up = std::thread::spawn(move || {
            // `accept_within_backstop` sets a timeout on the connection, which macOS refuses once
            // the client has gone.
            let mut ready = libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let backstop = trellis::testing::HANG_BACKSTOP.as_millis() as libc::c_int;
            while unsafe { libc::poll(&mut ready, 1, backstop) } != 0 {
                drop(listener.accept());
                if stop.load(Ordering::SeqCst) {
                    return;
                }
            }
        });
        Self {
            socket: paths.socket,
            done,
            hanging_up: Some(hanging_up),
            _owner: owner,
        }
    }
}
impl Drop for NoDaemon {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        // One more connection wakes the thread. Without it a join would never return.
        if UnixStream::connect(&self.socket).is_ok() {
            let _ = self.hanging_up.take().unwrap().join();
        }
    }
}

/// Ask both forms the same call and check that the text form is the default reply with its
/// envelope moved, byte for byte, into the text. Returns the envelope and the text line's size.
fn same(default: &mut Peer, text: &mut Peer, name: &str, arguments: Value) -> (Value, usize) {
    let default_line = default.settled(name, &arguments);
    let text_line = text.settled(name, &arguments);
    let envelope = same_line(&default_line, &text_line, default.modern);
    (envelope, text_line.len())
}

/// The same check for a call that fails, which may stay retryable. Returns its error.
fn same_failure(default: &mut Peer, text: &mut Peer, name: &str, arguments: Value) -> Value {
    let default_line = default.call(name, &arguments);
    let text_line = text.call(name, &arguments);
    let mut envelope = same_line(&default_line, &text_line, default.modern);
    assert!(envelope.get("data").is_none(), "{envelope}");
    envelope["error"].take()
}

fn same_line(default_line: &[u8], text_line: &[u8], modern: bool) -> Value {
    assert!(default_line.len() < RESPONSE_BYTES);
    assert!(text_line.len() < 2 * RESPONSE_BYTES);
    let mut expected: Value = serde_json::from_slice(default_line).unwrap();
    let result = expected["result"].as_object_mut().unwrap();
    let envelope = result.remove("structuredContent").unwrap();
    let whole = serde_json::to_string(&envelope).unwrap();
    // The envelope's exact bytes are in the default line.
    assert!(String::from_utf8_lossy(default_line).contains(&whole));
    result["content"] = json!([{"type":"text","text":whole}]);
    assert_eq!(result["isError"], envelope.get("error").is_some());
    assert_eq!(result.contains_key("resultType"), modern);
    let actual: Value = serde_json::from_slice(text_line).unwrap();
    assert_eq!(actual, expected);
    envelope
}

/// A default and a `--text-results` client with every tool.
fn both(home: &Path, root: &Path, modern: bool) -> (Peer, Peer) {
    let mut default = Peer::start(home, root, &["--tools", "all"], modern);
    // Its daemon answers first, so the second client starts none.
    default.ask("tools/list", json!({}));
    let text = Peer::start(home, root, &["--tools", "all", "--text-results"], modern);
    (default, text)
}

/// Both catalogs hold the same tools; only the output schemas are gone.
fn same_catalog(default: &mut Peer, text: &mut Peer) {
    let mut expected: Value =
        serde_json::from_slice(&default.ask("tools/list", json!({}))).unwrap();
    for tool in expected["result"]["tools"].as_array_mut().unwrap() {
        assert!(
            tool.as_object_mut()
                .unwrap()
                .remove("outputSchema")
                .is_some()
        );
    }
    let actual: Value = serde_json::from_slice(&text.ask("tools/list", json!({}))).unwrap();
    assert_eq!(actual, expected);
}

fn checkout(home: &Path) -> std::path::PathBuf {
    let root = home.join("checkout");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    let mut source = "pub fn target() {}\n".to_owned();
    let names: Vec<String> = (0..60)
        .map(|i| format!("caller_{}_{i:03}", "x".repeat(900)))
        .collect();
    for name in &names {
        source.push_str(&format!("pub fn {name}() {{ target(); }}\n"));
    }
    let calls: String = names.iter().map(|name| format!(" {name}();")).collect();
    source.push_str(&format!("pub fn entry() {{{calls} }}\n"));
    fs::write(root.join("src/lib.rs"), source).unwrap();
    root
}

/// A describe starts a cold checkout's first index; wait for it.
pub(crate) fn index(home: &Path, root: &Path) {
    let mut peer = Peer::start(home, root, &[], true);
    let describe = json!({"schemaVersion":1});
    let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
    loop {
        let line = peer.settled("trellis_workspace_describe", &describe);
        let reply: Value = serde_json::from_slice(&line).unwrap();
        if reply["result"]["structuredContent"]["data"]["indexState"] == "ready" {
            return;
        }
        assert!(Instant::now() < deadline, "never indexed: {reply}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn text_results_carry_the_default_data_in_modern_mode_with_all_tools() {
    let home = tempfile::tempdir().unwrap();
    let root = checkout(home.path());
    let _cleanup = Cleanup(home.path());
    index(home.path(), &root);
    let tools = ["--tools", "all"];
    let mut default = Peer::start(home.path(), &root, &tools, true);
    let mut text = Peer::start(
        home.path(),
        &root,
        &["--tools", "all", "--text-results"],
        true,
    );
    same_catalog(&mut default, &mut text);

    let (found, _) = same(
        &mut default,
        &mut text,
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"target"}),
    );
    let target = &found["data"]["symbols"][0]["symbolId"];
    let (failed, _) = same(
        &mut default,
        &mut text,
        "trellis_declaration",
        json!({"schemaVersion":1,"lookupKey":"src/lib.rs::missing"}),
    );
    assert!(failed["error"]["code"].is_string(), "{failed}");

    // A later page of a list that the page target cut.
    let callers =
        |offset: u64| json!({"schemaVersion":1,"symbolId":target,"limit":50,"offset":offset});
    let (first, _) = same(
        &mut default,
        &mut text,
        "trellis_incoming_calls",
        callers(0),
    );
    let next = first["data"]["page"]["nextOffset"].as_u64().unwrap();
    assert!(next < 50, "the page target cut the page: {next}");
    let (later, _) = same(
        &mut default,
        &mut text,
        "trellis_incoming_calls",
        callers(next),
    );
    assert_eq!(later["data"]["page"]["offset"], next);
    assert!(!later["data"]["callers"].as_array().unwrap().is_empty());

    // An answer clipped at the response cap: its escaped line is longer than that cap.
    let (clipped, bytes) = same(
        &mut default,
        &mut text,
        "trellis_call_graph",
        json!({"schemaVersion":1,"lookupKey":"src/lib.rs::entry","direction":"callees",
            "depth":1,"maxCalls":60,"maxNodes":60}),
    );
    assert_eq!(clipped["truncationReason"], "response_bytes");
    assert!(clipped["data"]["responseOmitted"]["edges"].as_u64() > Some(0));
    assert!(bytes > RESPONSE_BYTES, "{bytes}");
}

#[test]
fn text_results_carry_the_default_data_in_legacy_mode_with_explore() {
    let home = tempfile::tempdir().unwrap();
    let root = checkout(home.path());
    let _cleanup = Cleanup(home.path());
    index(home.path(), &root);
    let mut default = Peer::start(home.path(), &root, &["--tools", "explore"], false);
    let mut text = Peer::start(
        home.path(),
        &root,
        &["--tools", "explore", "--text-results"],
        false,
    );
    same_catalog(&mut default, &mut text);
    let callers = |offset: Option<u64>| {
        let mut arguments = json!({"schemaVersion":1,"target":"src/lib.rs::target",
            "aspects":["callers"],"limit":50,"detail":"full"});
        if let Some(offset) = offset {
            arguments["offset"] = json!(offset);
        }
        arguments
    };
    let page = |answer: &Value| answer["data"]["sections"][0]["page"].clone();
    let (first, _) = same(&mut default, &mut text, "trellis_explore", callers(None));
    assert_eq!(first["truncated"], true);
    let next = page(&first)["nextOffset"].as_u64().unwrap();
    let (later, _) = same(
        &mut default,
        &mut text,
        "trellis_explore",
        callers(Some(next)),
    );
    assert_eq!(page(&later)["offset"], next);
    // A compact page is the one answer the mode changes: it ends where its text still fits the
    // client (#1852), so it is the start of the default page.
    let mut compact = callers(None);
    compact["detail"] = json!("compact");
    let whole: Value =
        serde_json::from_slice(&default.settled("trellis_explore", &compact)).unwrap();
    let whole = &whole["result"]["structuredContent"];
    let cut: Value = serde_json::from_slice(&text.settled("trellis_explore", &compact)).unwrap();
    let cut = cut["result"]["content"][0]["text"].as_str().unwrap();
    assert!(cut.len() <= 10_240, "{} bytes", cut.len());
    let cut: Value = serde_json::from_str(cut).unwrap();
    let rows = |answer: &Value| answer["data"]["sections"][0]["rows"].clone();
    let (whole, cut_rows) = (rows(whole), rows(&cut));
    let count = cut_rows.as_array().unwrap().len();
    assert!(count > 1 && count < whole.as_array().unwrap().len());
    assert_eq!(
        cut_rows.as_array().unwrap()[..],
        whole.as_array().unwrap()[..count]
    );
    assert_eq!(page(&cut)["nextOffset"], count);
    assert_eq!(cut["truncationReason"], "response_bytes");
    let (failed, _) = same(
        &mut default,
        &mut text,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/lib.rs::tarret"}),
    );
    assert_eq!(failed["error"]["code"], "not_found");
}

/// Failures of a call are tool results and move into the text. A JSON-RPC error has no tool
/// result, so its line is the default one byte for byte.
#[test]
fn text_results_carry_invalid_arguments() {
    let home = tempfile::tempdir().unwrap();
    let root = checkout(home.path());
    let _cleanup = Cleanup(home.path());
    for modern in [true, false] {
        let (mut default, mut text) = both(home.path(), &root, modern);
        for (name, arguments, code) in [
            ("trellis_workspace_describe", json!({}), "invalid_request"),
            (
                "trellis_find_symbols",
                json!({"schemaVersion":1,"query":"target","surprise":true}),
                "invalid_request",
            ),
            (
                "trellis_find_symbols",
                json!({"schemaVersion":1,"query":"target","limit":0}),
                "range_too_large",
            ),
        ] {
            let error = same_failure(&mut default, &mut text, name, arguments);
            assert_eq!(error["code"], code, "{error}");
        }
        let unknown = default.call("trellis_missing", &json!({}));
        assert_eq!(text.call("trellis_missing", &json!({})), unknown);
        let reply: Value = serde_json::from_slice(&unknown).unwrap();
        assert!(reply["error"]["code"].is_i64(), "{reply}");
    }
}

/// `trellis_metrics` lists every file with a syntax error whole, and no page can shorten that.
#[test]
fn text_results_carry_response_too_large() {
    let home = tempfile::tempdir().unwrap();
    let root = checkout(home.path());
    let deep = ["a", "b", "c"].map(|name| name.repeat(200)).join("/");
    fs::create_dir_all(root.join(&deep)).unwrap();
    for file in 0..=RESPONSE_BYTES / deep.len() {
        fs::write(
            root.join(&deep).join(format!("{file}.rs")),
            "fn broken( {\n",
        )
        .unwrap();
    }
    let _cleanup = Cleanup(home.path());
    index(home.path(), &root);
    let (mut default, mut text) = both(home.path(), &root, true);
    let (failed, _) = same(
        &mut default,
        &mut text,
        "trellis_metrics",
        json!({"schemaVersion":1,"metric":"parameters"}),
    );
    assert_eq!(failed["error"]["code"], "response_too_large", "{failed}");
    assert!(failed.get("data").is_none());
}

/// With no daemon to reach, the relay itself answers.
#[test]
fn text_results_carry_the_relays_own_failures() {
    let home = tempfile::tempdir().unwrap();
    let root = checkout(home.path());
    let _cleanup = Cleanup(home.path());
    for modern in [true, false] {
        let (mut default, mut text) = both(home.path(), &root, modern);
        // Each relay has its daemon before that goes.
        same_catalog(&mut default, &mut text);
        let _no_daemon = NoDaemon::replace(home.path());
        let describe = json!({"schemaVersion":1});
        let error = same_failure(
            &mut default,
            &mut text,
            "trellis_workspace_describe",
            describe,
        );
        assert_eq!(error["code"], "workspace_selection_failed", "{error}");
        let get = json!({"name":"trellis_propose_rules"});
        let refused = default.ask("prompts/get", get.clone());
        assert_eq!(text.ask("prompts/get", get), refused);
        let reply: Value = serde_json::from_slice(&refused).unwrap();
        assert_eq!(
            reply["error"]["data"]["code"], "daemon_unavailable",
            "{reply}"
        );
    }
}

#[test]
fn text_results_and_full_output_schemas_are_refused_together() {
    let output = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")))
        .args(["mcp", "--text-results", "--full-output-schemas"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}
